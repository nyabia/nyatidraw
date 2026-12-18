// A raw, linear-premultiplied raster input for the regular layer stack.
@group(0) @binding(0) var original: texture_2d<f32>;
@group(1) @binding(0) var source: texture_2d<f32>;
@group(1) @binding(1) var selection: texture_2d<f32>;

struct Parameters {
    // Original texel origin, then tile origin relative to the compact selection.
    origins: vec4<i32>,
    // First pixel-center inverse sample, then its x/y pixel increments.
    inverse_start_dx: vec4<f32>,
    inverse_dy: vec4<f32>,
    // Local paste bounds, exclusive upper edge (empty when not affected).
    paste: vec4<i32>,
    // Packed by row: -1 for no fixed point, -2 for a fixed row, else fixed x.
    stationary: array<vec4<i32>, 32>,
}
@group(1) @binding(2) var<uniform> parameters: Parameters;

@vertex
fn vertex_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let positions = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    return vec4<f32>(positions[index], 0.0, 1.0);
}

fn bytes(pixel: vec4<f32>) -> vec4<u32> {
    return vec4<u32>(round(pixel * 255.0));
}

fn selected(at: vec2<i32>) -> vec4<u32> {
    if any(at < vec2<i32>(0)) || any(at >= vec2<i32>(textureDimensions(selection))) {
        return vec4<u32>(0u);
    }
    let coverage = u32(round(textureLoad(selection, at, 0).r * 255.0));
    return (bytes(textureLoad(source, at, 0)) * coverage + vec4<u32>(127u)) / 255u;
}

fn filtered(at: vec2<f32>) -> vec4<u32> {
    // selected() bounds each tap in integer coordinates. An extra float
    // extent check dropped valid transformed pixels on DX12.
    let base = vec2<i32>(floor(at));
    let f = fract(at);
    let top_left = selected(base);
    if all(f == vec2<f32>(0.0)) { return top_left; }
    let top_right = selected(base + vec2<i32>(1, 0));
    let bottom_left = selected(base + vec2<i32>(0, 1));
    let bottom_right = selected(base + vec2<i32>(1, 1));
    let value = vec4<f32>(top_left) * ((1.0 - f.x) * (1.0 - f.y))
        + vec4<f32>(top_right) * (f.x * (1.0 - f.y))
        + vec4<f32>(bottom_left) * ((1.0 - f.x) * f.y)
        + vec4<f32>(bottom_right) * (f.x * f.y);
    return vec4<u32>(floor(value + vec4<f32>(0.5)));
}

@fragment
fn fragment_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let local = vec2<i32>(position.xy);
    let at = parameters.origins.xy + local;
    var raw = vec4<u32>(0u);
    if all(at < vec2<i32>(textureDimensions(original))) {
        raw = bytes(textureLoad(original, at, 0));
    }
    let stationary = parameters.stationary[local.y / 4][local.y % 4];
    if stationary == -2 || local.x == stationary {
        return vec4<f32>(raw) / 255.0;
    }
    let remaining = raw - min(raw, selected(parameters.origins.zw + local));
    if any(local < parameters.paste.xy) || any(local >= parameters.paste.zw) {
        return vec4<f32>(remaining) / 255.0;
    }
    let p = vec2<f32>(local);
    let sample_at = parameters.inverse_start_dx.xy
        + parameters.inverse_start_dx.zw * p.x + parameters.inverse_dy.xy * p.y;
    let paste = filtered(sample_at);
    let over = paste + (remaining * (255u - paste.a) + vec4<u32>(127u)) / 255u;
    return vec4<f32>(vec4<u32>(min(over.rgb, vec3<u32>(over.a)), over.a)) / 255.0;
}
