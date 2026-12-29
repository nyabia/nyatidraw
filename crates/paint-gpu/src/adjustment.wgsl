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
    fx: vec4<u32>,
    selection_origin: vec4<u32>,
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

// Blocks divide the signed tile grid. All columns are read once.
fn reduce_blocks(id: vec3<u32>, index: u32) {
    let edge = params.fx.z;
    let y = id.y * edge;
    var column = vec4<f32>(0.);
    for (var i = 0u; i < edge; i++) {
        column += sample_pixel(index, vec2<i32>(i32(id.x), i32(y + i)));
    }
    row[id.x] = column;
    workgroupBarrier();
    if id.x % edge == 0u {
        var sum = row[id.x];
        for (var i = 1u; i < edge; i++) { sum += row[id.x + i]; }
        horizontal[scratch_index(vec3<u32>(id.x, y, id.z))] = sum / f32(edge * edge);
    }
}

@compute @workgroup_size(128, 1, 1)
fn blur_rows(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = (params.first + id.z) * 11u;
    if params.fx.x == 9u {
        reduce_blocks(id, index);
        return;
    }
    let p = vec2<i32>(id.xy) - vec2<i32>(i32(params.radius));
    row[id.x] = sample_pixel(index, p);
    if id.x < 2u * params.radius {
        row[id.x + 128u] = sample_pixel(index, p + vec2<i32>(128, 0));
    }
    workgroupBarrier();
    let center = id.x + params.radius;
    if params.fx.x == 11u {
        var alpha = row[center].a;
        for (var i = 1u; i <= params.radius; i++) {
            alpha = max(alpha, max(row[center-i].a, row[center+i].a));
        }
        horizontal[scratch_index(id)] = vec4<f32>(alpha);
        return;
    }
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

fn grain_level(index: u32, p: vec2<u32>) -> f32 {
    let origin = vec2<u32>(table[index],table[index+1u]) + params.selection_origin.xy;
    let doc = vec2<i32>(origin + p);
    let scale = i32(params.fx.z);
    let cell = vec2<u32>(doc / scale - select(vec2<i32>(0), vec2<i32>(1), doc % scale < vec2<i32>(0)));
    var h = (cell.x * 0x8da6b343u) ^ (cell.y * 0xd8163841u) ^ 0xb04bc7f3u;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    return f32((h ^ (h >> 16u)) & 65535u) / 65535. - 0.5;
}

fn tone(input_rgb: vec3<f32>, index: u32, p: vec2<u32>) -> vec3<f32> {
    let ctrl = params.fx;
    let lum = dot(input_rgb, vec3<f32>(0.2126,0.7152,0.0722));
    var result = input_rgb;
    switch ctrl.x {
        case 1u: {
            let v = (input_rgb * 255. - f32(ctrl.y)) / f32(ctrl.z-ctrl.y);
            return pow(clamp(v,vec3<f32>(0.),vec3<f32>(1.)), vec3<f32>(100. / f32(ctrl.w)));
        }
        case 2u: {
            let shifts = vec3<f32>(bitcast<vec3<i32>>(ctrl.yzw)) * 0.01;
            return input_rgb + shifts * (1. - abs(2. * lum - 1.));
        }
        case 3u: { result = vec3<f32>(lum); }
        case 4u: { result = vec3<f32>(1.) - input_rgb; }
        case 5u: { result = mix(unpack4x8unorm(ctrl.z).rgb, unpack4x8unorm(ctrl.w).rgb, lum); }
        case 6u: { result = vec3<f32>(step(f32(ctrl.z) / 255., lum)); }
        case 7u: {
            let intervals = f32(ctrl.z - 1u);
            result = floor(input_rgb * intervals + 0.5) / intervals;
        }
        case 8u: { result = input_rgb + vec3<f32>(grain_level(index, p)); }
        default: { return (hsv_adjust(input_rgb) - 0.5) * params.contrast + 0.5 + params.brightness; }
    }
    return mix(input_rgb, result, f32(ctrl.y) * 0.01);
}

fn to_linear(value: vec3<f32>) -> vec3<f32> {
    return select(pow((value + 0.055) / 1.055, vec3<f32>(2.4)), value / 12.92, value <= vec3<f32>(0.04045));
}

fn correction(rgba: vec4<f32>, amount: u32, index: u32, p: vec2<u32>) -> vec4<f32> {
    let rgb = min(vec3<f32>(1), rgba.rgb / rgba.a);
    let srgb = select(1.055 * pow(rgb, vec3<f32>(1.0 / 2.4)) - 0.055, rgb * 12.92, rgb <= vec3<f32>(0.0031308));
    let adjusted = clamp(tone(srgb, index, p), vec3<f32>(0), vec3<f32>(1));
    let linear = to_linear(adjusted);
    let corrected = floor(linear * rgba.a * 255.0 + 0.5);
    let blended = mix(rgba.rgb * 255.0, corrected, f32(amount) / 255.0);
    return vec4<f32>(blended / 255.0, rgba.a);
}

fn spatial(id: vec3<u32>, original: vec4<f32>) -> vec4<f32> {
    let strength = f32(params.fx.y) * 0.01;
    if params.fx.x == 9u {
        let edge = params.fx.z;
        let corner = vec3<u32>((id.xy / edge) * edge, id.z);
        let average = horizontal[scratch_index(corner)];
        if params.locked == 0u {
            return mix(min(original, original.aaaa), average, strength);
        }
        let result = average.rgb * (original.a / max(average.a, 0.0000001));
        return vec4<f32>(mix(original.rgb, result, strength), original.a);
    }
    if params.fx.x == 11u {
        var outer = original.a;
        let start = scratch_index(id);
        for (var i = 0u; i <= params.radius * 2u; i++) {
            outer = max(outer, horizontal[start + i * 128u].a);
        }
        let ink = to_linear(unpack4x8unorm(params.fx.z).rgb);
        return original + vec4<f32>(ink, 1.) * ((outer - original.a) * strength);
    }
    let blurred = blur_columns(id);
    if params.fx.x == 10u {
        let detail = original.rgb - blurred.rgb * (original.a / max(blurred.a, 0.0000001));
        return vec4<f32>(clamp(original.rgb + detail * strength, vec3<f32>(0.), original.aaa), original.a);
    }
    if params.locked != 0u {
        return vec4<f32>(blurred.rgb * (original.a / max(blurred.a, 0.0000001)), original.a);
    }
    return blurred;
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
    let neighborhood = params.radius != 0u || params.fx.x == 9u;
    let keep_alpha = !neighborhood || params.locked != 0u || params.fx.x == 10u;
    if amount == 0u || (original.a == 0.0 && keep_alpha) {
        output[address] = raw;
        return;
    }
    if !neighborhood {
        output[address] = pack4x8unorm(correction(original, amount, index, id.xy));
        return;
    }
    let filtered = spatial(id,original);
    let result = mix(min(original, original.aaaa), filtered, f32(amount) / 255.0);
    let packed = pack4x8unorm(min(result, result.aaaa));
    output[address] = select(packed, raw, original.a == 0.0 && packed == 0u);
}
