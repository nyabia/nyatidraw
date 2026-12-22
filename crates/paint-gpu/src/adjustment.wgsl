struct Params {
    first: u32,
    radius: u32,
    locked: u32,
    width: u32,
    height: u32,
    hue: f32,
    saturation: f32,
    value: f32,
    brightness: f32,
    contrast: f32,
    markers: u32,
    generation: u32,
    weights: array<vec4<f32>, 9>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> source: array<u32>;
@group(0) @binding(2) var<storage, read> table: array<u32>;
@group(0) @binding(3) var<storage, read_write> horizontal: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> output: array<u32>;

fn coverage(index: u32, p: vec2<u32>) -> u32 {
    if params.width == 0u { return 255u; }
    let x = table[index] + p.x;
    let y = table[index + 1u] + p.y;
    if x >= params.width || y >= params.height { return 0u; }
    let byte = y * params.width + x;
    let packed = table[11264u + byte / 4u];
    return (packed >> ((byte % 4u) * 8u)) & 255u;
}

// Each output tile has nine signed neighbors. Slot zero is transparent.
fn load_pixel(index: u32, p: vec2<i32>) -> u32 {
    let q = vec2<u32>(p + vec2<i32>(128));
    let slot = table[index + 2u + (q.y >> 7u) * 3u + (q.x >> 7u)];
    if slot == 0u { return 0u; }
    return source[(slot - 1u) * 16384u + (q.y & 127u) * 128u + (q.x & 127u)];
}

fn sample_pixel(index: u32, p: vec2<i32>) -> vec4<f32> {
    let rgba = unpack4x8unorm(load_pixel(index, p));
    return min(rgba, rgba.aaaa);
}

fn weight(offset: u32) -> f32 {
    return params.weights[offset / 4u][offset % 4u];
}

fn scratch_index(id: vec3<u32>) -> u32 {
    return (id.z * (128u + 2u * params.radius) + id.y) * 128u + id.x;
}

// Decode one signed row and its halo once for all 128 horizontal convolutions.
var<workgroup> row: array<vec4<f32>, 192>;

@compute @workgroup_size(128, 1, 1)
fn blur_rows(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = (params.first + id.z) * 11u;
    let p = vec2<i32>(id.xy) - vec2<i32>(i32(params.radius));
    row[id.x] = sample_pixel(index, p);
    if id.x < 2u * params.radius {
        row[id.x + 128u] = sample_pixel(index, p + vec2<i32>(128, 0));
    }
    workgroupBarrier();
    let center = id.x + params.radius;
    var sum = row[center] * weight(0u);
    for (var i = 1u; i <= params.radius; i++) {
        sum += (row[center - i] + row[center + i]) * weight(i);
    }
    horizontal[scratch_index(id)] = sum;
}

fn blur_columns(id: vec3<u32>) -> vec4<f32> {
    let center = scratch_index(id) + params.radius * 128u;
    var sum = horizontal[center] * weight(0u);
    for (var i = 1u; i <= params.radius; i++) {
        sum += (horizontal[center - i * 128u] + horizontal[center + i * 128u]) * weight(i);
    }
    return sum;
}

fn hsv_adjust(rgb: vec3<f32>) -> vec3<f32> {
    let v = max(max(rgb.r, rgb.g), rgb.b);
    let d = v - min(min(rgb.r, rgb.g), rgb.b);
    var h = 0.0;
    var s = 0.0;
    if d > 0.0 {
        s = d / v;
        if rgb.r == v { h = (rgb.g - rgb.b) / d; }
        else if rgb.g == v { h = 2.0 + (rgb.b - rgb.r) / d; }
        else { h = 4.0 + (rgb.r - rgb.g) / d; }
    }
    let hue = fract((h + params.hue) / 6.0) * 6.0;
    let color = clamp(abs((vec3<f32>(hue) + vec3<f32>(0, 4, 2)) % 6.0 - 3.0) - 1.0, vec3<f32>(0), vec3<f32>(1));
    return min(1.0, v * params.value) * mix(vec3<f32>(1), color, min(1.0, s * params.saturation));
}

fn correction(rgba: vec4<f32>, amount: u32) -> vec4<f32> {
    let rgb = min(vec3<f32>(1), rgba.rgb / rgba.a);
    let srgb = select(1.055 * pow(rgb, vec3<f32>(1.0 / 2.4)) - 0.055, rgb * 12.92, rgb <= vec3<f32>(0.0031308));
    let adjusted = clamp((hsv_adjust(srgb) - 0.5) * params.contrast + 0.5 + params.brightness, vec3<f32>(0), vec3<f32>(1));
    let linear = select(pow((adjusted + 0.055) / 1.055, vec3<f32>(2.4)), adjusted / 12.92, adjusted <= vec3<f32>(0.04045));
    let corrected = floor(linear * rgba.a * 255.0 + 0.5);
    let blended = mix(rgba.rgb * 255.0, corrected, f32(amount) / 255.0);
    return vec4<f32>(blended / 255.0, rgba.a);
}

@compute @workgroup_size(8, 8, 1)
fn adjust(@builtin(global_invocation_id) id: vec3<u32>) {
    let tile = params.first + id.z;
    if id.x == 0u && id.y == 0u {
        output[params.markers + tile] = params.generation;
    }
    let index = tile * 11u;
    let address = tile * 16384u + id.y * 128u + id.x;
    let raw = load_pixel(index, vec2<i32>(id.xy));
    let original = unpack4x8unorm(raw);
    let amount = coverage(index, id.xy);
    if amount == 0u || (original.a == 0.0 && (params.radius == 0u || params.locked != 0u)) {
        output[address] = raw;
        return;
    }
    if params.radius == 0u {
        output[address] = pack4x8unorm(correction(original, amount));
        return;
    }
    var filtered = blur_columns(id);
    if params.locked != 0u {
        filtered = vec4<f32>(filtered.rgb * (original.a / filtered.a), original.a);
    }
    let result = mix(min(original, original.aaaa), filtered, f32(amount) / 255.0);
    let packed = pack4x8unorm(min(result, result.aaaa));
    output[address] = select(packed, raw, original.a == 0.0 && packed == 0u);
}
