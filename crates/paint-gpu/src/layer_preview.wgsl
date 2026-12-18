struct Crop {
    origin: vec2u,
    size: vec2u,
    output_size: vec2u,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(1) @binding(0) var<uniform> crop: Crop;

@vertex
fn vertex_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = array<vec2f, 3>(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(p[i], 0.0, 1.0);
}

@fragment
fn fragment_main(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let footprint = vec2f(crop.size) / vec2f(crop.output_size);
    let count = clamp(vec2u(ceil(footprint)), vec2u(1u), vec2u(8u));
    let start = floor(pixel.xy) * footprint;
    let step = footprint / vec2f(count);
    var color = vec4f(0.0);
    for (var y = 0u; y < count.y; y++) {
        for (var x = 0u; x < count.x; x++) {
            let position = start + (vec2f(vec2u(x, y)) + 0.5) * step;
            let uv = crop.origin + min(vec2u(position), crop.size - 1u);
            color += textureLoad(source, vec2i(uv), 0);
        }
    }
    return color / f32(count.x * count.y);
}
