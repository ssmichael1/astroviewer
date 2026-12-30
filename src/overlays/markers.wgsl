// One quad per star. Distances are in physical pixels so the antialiasing
// fringe stays one pixel wide on both standard and high-DPI displays.
struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) delta: vec2<f32>,
    @location(1) @interpolate(flat) shape: vec4<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(3) @interpolate(flat) outline: vec2<f32>,
}

@vertex
fn vertex(@builtin(vertex_index) i:u32, @location(0) screen:vec4<f32>,
          @location(1) shape:vec4<f32>, @location(2) color:vec4<f32>,
          @location(3) outline:vec2<f32>) -> Varyings {
    let corners = array(vec2(-1.,-1.),vec2(1.,-1.),vec2(-1.,1.),
                        vec2(-1.,1.),vec2(1.,-1.),vec2(1.,1.));
    let delta = corners[i] * (shape.y + shape.z + outline.x + 2.);
    return Varyings(vec4(screen.xy + delta * screen.zw, 0., 1.), delta, shape, color, outline);
}

@fragment
fn fragment(in:Varyings) -> @location(0) vec4<f32> {
    let r = in.shape.x;
    let outer = in.shape.y;
    let kind = u32(in.shape.w);
    var p = abs(in.delta);
    var distance = abs(length(p) - r);
    if kind == 3u {
        distance = abs(p.x + p.y - outer) * 0.70710678;
    } else if kind != 0u {
        if kind == 2u {
            p = abs(vec2(p.x+p.y,p.x-p.y)) * 0.70710678;
        }
        if kind != 4u { p = vec2(max(p.x,p.y),min(p.x,p.y)); }
        distance = length(p - vec2(clamp(p.x,r,outer),0.));
    }
    let edge = in.shape.z + 0.5 - distance;
    let ink = in.color * clamp(edge,0.,1.);
    let shadow = in.outline.y * clamp(edge + in.outline.x,0.,1.);
    return vec4(ink.rgb, ink.a + shadow * (1. - ink.a));
}
