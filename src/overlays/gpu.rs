use super::{Pos2, Rect, State, Stroke};
use eframe::{
    egui_wgpu::{self, RenderState},
    wgpu,
};

pub(super) const LIMIT: usize = 4000;
type Instance = [f32; 14];

#[derive(Clone)]
pub(super) struct Markers {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
}
impl Markers {
    pub(super) fn new(state: &RenderState) -> Option<Self> {
        // The shader emits egui's premultiplied gamma-space colors.
        if state.target_format.is_srgb() {
            return None;
        }
        let device = &state.device;
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Star symbols"),
            source: wgpu::ShaderSource::Wgsl(include_str!("markers.wgsl").into()),
        });
        let attrs = wgpu::vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4,3=>Float32x2];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Star symbols"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: state.target_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(e) = pollster::block_on(errors.pop()) {
            tracing::warn!("GPU markers unavailable: {e}");
            return None;
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Star instances"),
            size: (LIMIT * size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(Self { pipeline, buffer })
    }
    pub(super) fn batch(&self, bounds: Rect, scale: f32) -> Batch {
        Batch {
            gpu: self.clone(),
            bounds,
            scale,
            instances: Vec::new(),
        }
    }
}

pub(super) struct Batch {
    gpu: Markers,
    bounds: Rect,
    scale: f32,
    instances: Vec<Instance>,
}
impl Batch {
    pub(super) fn push(
        &mut self,
        c: Pos2,
        r: f32,
        outer: f32,
        ink: Stroke,
        state: Option<State>,
        outline: u8,
    ) {
        let kind = match state {
            None => 0.,
            Some(State::Solved) => 1.,
            Some(State::Identified) => 2.,
            Some(State::Unmatched) => 3.,
            Some(State::Faint) => 4.,
        };
        let s = self.scale;
        let pos = (c - self.bounds.min) / self.bounds.size();
        let [red, green, blue, a] = ink.color.to_array().map(|ch| ch as f32 / 255.);
        self.instances.push([
            2. * pos.x - 1.,
            1. - 2. * pos.y,
            2. / (s * self.bounds.width()),
            -2. / (s * self.bounds.height()),
            r * s,
            outer * s,
            ink.width * s * 0.5,
            kind,
            red,
            green,
            blue,
            a,
            s,
            outline as f32 / 255.,
        ]);
    }
    pub(super) fn callback(self) -> egui::PaintCallback {
        egui_wgpu::Callback::new_paint_callback(self.bounds, self)
    }
}
impl egui_wgpu::CallbackTrait for Batch {
    fn prepare(
        &self,
        _: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &egui_wgpu::ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        _: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        queue.write_buffer(&self.gpu.buffer, 0, bytemuck::cast_slice(&self.instances));
        Vec::new()
    }
    fn paint(
        &self,
        _: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _: &egui_wgpu::CallbackResources,
    ) {
        pass.set_pipeline(&self.gpu.pipeline);
        pass.set_vertex_buffer(0, self.gpu.buffer.slice(..));
        pass.draw(0..6, 0..self.instances.len() as u32);
    }
}
