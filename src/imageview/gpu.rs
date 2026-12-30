//! Compute into an egui-native texture on the same device and queue as the UI.
//! The CPU never reads display pixels back except in the parity tests.
use super::{Colormap, Pixels, RgbaKey, TransferFn};
use eframe::{egui_wgpu::RenderState, wgpu};
use wgpu::{TextureFormat, TextureUsages};

pub(super) struct GpuImage {
    state: RenderState,
    pipeline: wgpu::ComputePipeline,
    controls: wgpu::Buffer,
    source: Option<wgpu::Texture>,
    serial: Option<u64>,
    target: Option<Target>,
    last: Option<(RgbaKey, [u32; 4])>,
    loop_len: usize,
    // These Arc clones only reference unmodified frames already held by the FITS source.
    cached: Vec<(Pixels, wgpu::Buffer)>,
}

struct Target {
    texture: wgpu::Texture,
    id: egui::TextureId,
    means: wgpu::Buffer,
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        dimension: wgpu::TextureDimension::D2,
        mip_level_count: 1,
        sample_count: 1,
        format,
        usage: TextureUsages::TEXTURE_BINDING | usage,
        view_formats: &[],
    })
}

fn make_means(device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Binned means"),
        size: bytes,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    })
}

impl GpuImage {
    pub(super) fn new(state: &RenderState) -> Option<Self> {
        let device = &state.device;
        let limits = device.limits();
        if limits.max_compute_invocations_per_workgroup < 64
            || limits.max_storage_buffers_per_shader_stage == 0
            || limits.max_storage_textures_per_shader_stage == 0
        {
            return None;
        }
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("AstroViewer display"),
            source: wgpu::ShaderSource::Wgsl(include_str!("image.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("AstroViewer display"),
            module: &module,
            layout: None,
            entry_point: Some("display"),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(e) = pollster::block_on(errors.pop()) {
            tracing::warn!("GPU display unavailable: {e}");
            return None;
        }
        let controls = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Display controls"),
            size: 4 * (12 + 256),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(Self {
            state: state.clone(),
            pipeline,
            controls,
            source: None,
            serial: None,
            target: None,
            last: None,
            loop_len: 0,
            cached: Vec::new(),
        })
    }

    pub(super) fn set_loop_len(&mut self, count: usize) {
        if self.loop_len != count {
            self.cached.clear();
            self.loop_len = count;
        }
    }
    pub(super) fn render(
        &mut self,
        pixels: &Pixels,
        key: RgbaKey,
        region: Option<[u32; 4]>,
        map: &Colormap,
    ) -> Option<(egui::TextureId, [u32; 2])> {
        let device = &self.state.device;
        let queue = &self.state.queue;
        let bounds = region.unwrap_or([0, 0, key.width, key.height]);
        let [x, y, right, bottom] = bounds;
        let w = (right - x).div_ceil(key.bin);
        let h = (bottom - y).div_ceil(key.bin);
        let limits = device.limits();
        let bytes = if key.bin == 1 {
            4
        } else {
            w as u64 * h as u64 * 4
        };
        if key.width.max(key.height) > limits.max_texture_dimension_2d
            || bytes
                > limits
                    .max_storage_buffer_binding_size
                    .min(limits.max_buffer_size)
            || w == 0
            || h == 0
        {
            return None;
        }
        if self.last == Some((key, bounds)) {
            return Some((self.target.as_ref()?.id, [w, h]));
        }
        let (format, stride, data): (_, _, &[u8]) = match pixels {
            Pixels::U16(v) => (TextureFormat::R16Uint, 2, bytemuck::cast_slice(v)),
            Pixels::F32(v) => (TextureFormat::R32Uint, 4, bytemuck::cast_slice(v)),
        };
        let raw = self.source.get_or_insert_with(|| {
            texture(
                device,
                "Sensor",
                key.width,
                key.height,
                format,
                TextureUsages::COPY_DST,
            )
        });
        if (raw.width(), raw.height(), raw.format()) != (key.width, key.height, format) {
            *raw = texture(
                device,
                "Sensor",
                key.width,
                key.height,
                format,
                TextureUsages::COPY_DST,
            );
            self.serial = None;
        }
        let resize = self.target.as_ref().is_none_or(|t| {
            t.texture.width() != w || t.texture.height() != h || t.means.size() != bytes
        });
        if resize {
            let tex = texture(
                device,
                "Display",
                w,
                h,
                TextureFormat::Rgba8Unorm,
                TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
            );
            let view = tex.create_view(&Default::default());
            let sampler = wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            };
            let mut renderer = self.state.renderer.write();
            let id = if let Some(old) = self.target.take() {
                renderer.update_egui_texture_from_wgpu_texture_with_sampler_options(
                    device, &view, sampler, old.id,
                );
                old.id
            } else {
                renderer.register_native_texture_with_sampler_options(device, &view, sampler)
            };
            self.target = Some(Target {
                texture: tex,
                id,
                means: make_means(device, bytes),
            });
        }
        let target = self.target.as_mut()?;
        // A complete loop must fit. Caching a prefix of a large recording
        // can otherwise consume substantial VRAM without sustained benefit.
        const BUDGET: u64 = 192 * 1024 * 1024;
        let same_grid = !resize
            && self
                .last
                .is_some_and(|(prev, rect)| prev.bin == key.bin && rect == bounds);
        if !same_grid {
            self.cached.clear()
        }
        let cache_loop = key.bin > 1
            && (2..=128).contains(&self.loop_len)
            && bytes * self.loop_len as u64 <= BUDGET;
        let mut reuse = same_grid
            && self
                .last
                .is_some_and(|(prev, _)| prev.frame_serial == key.frame_serial);
        if !reuse && cache_loop {
            if let Some((_, buf)) = self
                .cached
                .iter()
                .find(|(frame, _)| frame.same_storage(pixels))
            {
                target.means = buf.clone();
                reuse = true;
            } else {
                if self.cached.len() >= self.loop_len {
                    self.cached.clear()
                }
                if !self.cached.is_empty() {
                    target.means = make_means(device, bytes)
                }
                self.cached.push((pixels.clone(), target.means.clone()));
            }
        }
        if !reuse && self.serial != Some(key.frame_serial) {
            queue.write_texture(
                raw.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(key.width * stride),
                    rows_per_image: None,
                },
                raw.size(),
            );
            self.serial = Some(key.frame_serial);
        }
        let m = key.shading.transfer_map();
        let mut params = [0u32; 12 + 256];
        params[..4].copy_from_slice(&[key.bin, u32::from(stride == 2), x, y]);
        params[4..12].copy_from_slice(
            &[
                m.scale_min,
                m.inv_range,
                if m.apply_gamma { m.inv_gamma } else { 1. },
                if m.transfer == TransferFn::Asinh {
                    m.asinh_alpha
                } else {
                    0.
                },
                m.asinh_o,
                m.asinh_lo,
                m.asinh_norm,
                if reuse { 1. } else { 0. },
            ]
            .map(f32::to_bits),
        );
        for (slot, [r, g, b]) in params[12..].iter_mut().zip(map.lut) {
            *slot = u32::from_le_bytes([r, g, b, 255]);
        }
        queue.write_buffer(&self.controls, 0, bytemuck::cast_slice(&params));
        let input = raw.create_view(&Default::default());
        let output = target.texture.create_view(&Default::default());
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Image resources"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&input),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&output),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.controls.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: target.means.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        queue.submit([encoder.finish()]);
        self.last = Some((key, bounds));
        Some((target.id, [w, h]))
    }
}

impl Drop for GpuImage {
    fn drop(&mut self) {
        if let Some(target) = self.target.take() {
            self.state.renderer.write().free_texture(&target.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imageview::{ColormapKind, DisplayParams, ImageViewer};
    use std::sync::Arc;
    fn read(state: &RenderState, tex: &wgpu::Texture) -> Vec<[u8; 4]> {
        let pitch = (tex.width() * 4).next_multiple_of(256);
        let buf = state.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU parity readback"),
            size: (pitch * tex.height()) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = state.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        state.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        state
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let mapped = buf.slice(..).get_mapped_range().unwrap();
        mapped
            .chunks_exact(pitch as usize)
            .flat_map(|row| {
                row[..tex.width() as usize * 4]
                    .chunks_exact(4)
                    .map(|p| p.try_into().unwrap())
            })
            .collect()
    }
    #[test]
    #[ignore = "requires a compute-capable GPU"]
    fn display_matches_cpu() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let state = pollster::block_on(RenderState::create(
            &Default::default(),
            &instance,
            None,
            Default::default(),
        ))
        .unwrap();
        eprintln!("Testing {}", state.adapter.get_info().name);
        #[cfg(feature = "starsolve")]
        crate::overlays::check_marker_pipeline(&state);
        let mut gpu = GpuImage::new(&state).expect("compute shader");
        let mut cpu = ImageViewer::new();
        let (w, h) = (71, 47);
        let raw: Vec<u16> = (0..w * h).map(|i| ((i * 1237) % 65536) as u16).collect();
        // Return to the first frame without another raw upload. A subsequent
        // zoom must fetch its own samples, not the previous frame's texture.
        gpu.set_loop_len(2);
        let first = Pixels::U16(Arc::new(vec![20000; (w * h) as usize]));
        let second = Pixels::U16(Arc::new(vec![40000; (w * h) as usize]));
        let gray = Colormap::new(ColormapKind::Grayscale);
        for (serial, p, bin, expected) in [
            (10, &first, 4, 20000),
            (11, &second, 4, 40000),
            (12, &first, 4, 20000),
            (12, &first, 1, 20000),
        ] {
            let key = RgbaKey::new(serial, w, h, bin, &Default::default(), &gray);
            gpu.render(p, key, None, &gray).unwrap();
            let result = read(&state, &gpu.target.as_ref().unwrap().texture);
            assert!(result
                .iter()
                .all(|px| px[0] == (expected * 255 / 65535) as u8));
            if serial == 12 && bin == 4 {
                assert_eq!(gpu.serial, Some(11))
            }
        }
        gpu.set_loop_len(0);
        assert!(gpu.cached.is_empty());
        let floats = raw.iter().map(|&x| x as f32 - 123.45).collect();
        for (serial, p) in [Pixels::U16(Arc::new(raw)), Pixels::F32(Arc::new(floats))]
            .iter()
            .enumerate()
        {
            for (bin, region) in [
                (1, None),
                (4, None),
                (3, None),
                (1, Some([3, 7, 68, 44])),
                (1, Some([4, 8, 69, 45])),
            ] {
                for (transfer, gamma, kind) in [
                    (TransferFn::Linear, 1., ColormapKind::Grayscale),
                    (TransferFn::Linear, 2.2, ColormapKind::Hot),
                    (TransferFn::Asinh, 0.1, ColormapKind::Viridis),
                    (TransferFn::Asinh, 1000., ColormapKind::Grayscale),
                ] {
                    let params = DisplayParams {
                        scale_min: 127.,
                        scale_max: 60123.,
                        asinh_offset: 10020.,
                        gamma,
                        transfer,
                        ..Default::default()
                    };
                    let map = Colormap::new(kind);
                    let key = RgbaKey::new(serial as u64, w, h, bin, &params, &map);
                    cpu.update_region(p, key, region.unwrap_or([0, 0, w, h]), &map);
                    let (id, size) = gpu.render(p, key, region, &map).unwrap();
                    assert_eq!(gpu.render(p, key, region, &map), Some((id, size)));
                    let result = read(&state, &gpu.target.as_ref().unwrap().texture);
                    assert_eq!(result.len(), cpu.image.pixels().len());
                    for (i, (a, b)) in result.iter().zip(cpu.image.pixels()).enumerate() {
                        // Transcendentals can round to either side of a palette boundary.
                        let b = b.to_array();
                        assert!(
                            a[3] == 255
                                && a.iter().zip(b).all(|(x, y)| {
                                    let tolerance = if kind == ColormapKind::Grayscale {
                                        1
                                    } else {
                                        4
                                    };
                                    x.abs_diff(y) <= tolerance
                                }),
                            "serial={serial} bin={bin} gamma={gamma} pixel={i}: {a:?} vs {b:?}"
                        );
                    }
                }
            }
        }
    }
}
