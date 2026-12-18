// One destination tile pulls from at most four original tiles, including signed workspace pixels.
@group(0) @binding(0) var page: texture_2d<f32>;
struct Selection { dimensions: vec4u, origin: vec4i }
@group(1) @binding(0) var<uniform> selection: Selection;
@group(1) @binding(1) var<storage, read> selection_bytes: array<u32>;

struct Tile {
    // Absolute output origin, then the absolute source at local (0, 0).
    origin: vec4i,
    // The old tile, default mask coverage and four valid-source bits.
    previous: vec4u,
    images: vec4u,
    masks: vec4u,
}
@group(2) @binding(0) var<uniform> tile: Tile;
@group(2) @binding(1) var<storage, read> outside: array<u32>;
@group(2) @binding(2) var<storage, read> masks: array<u32>;

@vertex
fn vertex_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let v = array<vec2f, 3>(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(v[index], 0.0, 1.0);
}

fn coverage(pixel: vec2i) -> u32 {
    if selection.dimensions.x == 0u { return 255u; }
    let local = vec2u(pixel - selection.origin.zw);
    if any(local >= selection.dimensions.yz) { return 0u; }
    let i = local.y * selection.dimensions.y + local.x;
    return (selection_bytes[i / 4u] >> (8u * (i % 4u))) & 255u;
}

const missing = 0xffffffffu;
fn pixel_index(pixel: vec2i) -> u32 {
    let local = vec2u(pixel) & vec2u(127u);
    return local.x + 128u * local.y;
}

fn rgba(pixel: vec2i, base: u32) -> vec4u {
    if all(vec2u(pixel) < textureDimensions(page)) {
        return vec4u(round(textureLoad(page, pixel, 0) * 255.0));
    }
    if base == missing { return vec4u(0u); }
    let word = outside[base + pixel_index(pixel)];
    return (vec4u(word) >> vec4u(0u, 8u, 16u, 24u)) & vec4u(255u);
}

fn alpha_mask(pixel: vec2i, base: u32) -> u32 {
    if base == missing { return tile.previous.z; }
    let i = pixel_index(pixel);
    return (masks[base + i / 4u] >> (8u * (i % 4u))) & 255u;
}

fn lerp_byte(a: u32, b: u32, t: u32) -> u32 {
    return (a * (255u - t) + b * t + 127u) / 255u;
}

struct Output { @location(0) color: vec4f, @location(1) mask: f32 }
@fragment
fn fragment_main(@builtin(position) xy: vec4f) -> Output {
    let local = vec2i(xy.xy);
    let dst = tile.origin.xy + local;
    let src = tile.origin.zw + local;
    let corner = ((tile.origin.zw & vec2i(127)) + local) / vec2i(128);
    let i = corner.x + 2 * corner.y;
    let cut = coverage(dst);
    let valid = (tile.previous.w & (1u << u32(i))) != 0u;
    let paste = select(0u, coverage(src), valid);
    let before = rgba(dst, tile.previous.x);
    let remaining = before - (before * cut + vec4u(127u)) / 255u;
    let moved = (rgba(src, tile.images[i]) * paste + vec4u(127u)) / 255u;
    let over = moved + (remaining * (255u - moved.a) + vec4u(127u)) / 255u;
    let cleared = lerp_byte(alpha_mask(dst, tile.previous.y), tile.previous.z, cut);
    let mask = lerp_byte(cleared, alpha_mask(src, tile.masks[i]), paste);
    return Output(vec4f(min(over, vec4u(over.a))) / 255.0, f32(mask) / 255.0);
}
