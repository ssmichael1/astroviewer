// Raw R16Uint samples or the bit patterns of R32 floats, with no filtering
// until after the display transfer function has been applied.
struct Controls {
    // bin, integer input, source left, source top
    geometry: vec4<u32>,
    // black, reciprocal range, reciprocal gamma, asinh alpha (0 for linear)
    curve: vec4<f32>,
    // pivot, asinh lower endpoint, normalization, reuse means
    stretch: vec4<f32>,
    palette: array<vec4<u32>, 64>,
}
@group(0) @binding(0) var raw: texture_2d<u32>;
@group(0) @binding(1) var output_image: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> controls: Controls;
@group(0) @binding(3) var<storage, read_write> means: array<f32>;

fn read_sample(p: vec2<u32>) -> f32 {
    let bits = textureLoad(raw, p, 0).r;
    return select(bitcast<f32>(bits), f32(bits), controls.geometry.y != 0u);
}

fn sample_mean(p: vec2<u32>, index: u32) -> f32 {
    let bin = controls.geometry.x;
    if bin == 1u { return read_sample(p + controls.geometry.zw); }
    if controls.stretch.w != 0.0 { return means[index]; }

    let start = p * bin;
    let end = min(start + bin, textureDimensions(raw));
    let span = end - start;
    let count = span.x * span.y;
    // Integer sums are exact for up to 65536 full-scale samples.
    if controls.geometry.y != 0u && count <= 65536u {
        var total = 0u;
        for (var y = start.y; y < end.y; y++) {
            for (var x = start.x; x < end.x; x++) {
                total += textureLoad(raw, vec2(x, y), 0).r;
            }
        }
        let rounded = floor(f32(total) / f32(count) + 0.5);
        means[index] = rounded;
        return rounded;
    }
    var sum = 0.0;
    // Match the CPU's column-first reduction, including partial edge blocks.
    for (var x = start.x; x < end.x; x++) {
        var column = 0.0;
        for (var y = start.y; y < end.y; y++) {
            column += read_sample(vec2(x, y));
        }
        sum += column;
    }
    var mean = sum / f32(count);
    if controls.geometry.y != 0u { mean = floor(mean + 0.5); }
    means[index] = mean;
    return mean;
}

@compute @workgroup_size(8, 8)
fn display(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(output_image);
    if any(id.xy >= size) { return; }
    let sample = sample_mean(id.xy, id.y * size.x + id.x);
    let curve = controls.curve;
    let stretch = controls.stretch;
    var t = clamp((sample - curve.x) * curve.y, 0.0, 1.0);
    if curve.w > 0.0 {
        let x = curve.w * (t - stretch.x);
        // Use odd symmetry to avoid cancellation in log(x + sqrt(x*x+1)).
        t = clamp((sign(x)*asinh(abs(x)) - stretch.y)*stretch.z, 0.0, 1.0);
    } else if curve.z != 1.0 && t > 0.0 {
        t = pow(t, curve.z);
    }
    let i = min(u32(t * 255.0), 255u);
    textureStore(output_image, id.xy, unpack4x8unorm(controls.palette[i/4u][i%4u]));
}
