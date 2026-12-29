struct Dab {
    size: vec2<u32>,
    stride: u32,
    source_stride: u32,
    center: vec2<f32>,
    radius: f32,
    hardness: f32,
    strength: f32,
    operation: u32,
    locked: u32,
    color: u32,
    origin: vec2<i32>,
    fraction: vec2<u32>,
    columns: vec2<u32>,
    source_columns: vec2<u32>,
    material: vec4<u32>,
    stamp: Nib,
};

struct Selection {
    dimensions: vec4<u32>,
    origin: vec4<i32>,
};

@group(0) @binding(0) var<uniform> dab: Dab;
@group(0) @binding(1) var<storage, read> source_pixels: array<u32>;
@group(0) @binding(2) var<storage, read_write> output_pixels: array<u32>;
@group(0) @binding(3) var<storage, read_write> sums: array<vec4<u32>>;
@group(1) @binding(0) var<uniform> selection: Selection;
@group(1) @binding(1) var<storage, read> coverage: array<u32>;

fn buffer_x(x: u32, columns: vec2<u32>) -> u32 {
    return select(x, x + columns.y, x >= columns.x);
}

fn channels(word: u32) -> vec4<u32> {
    return (vec4<u32>(word) >> vec4<u32>(0u, 8u, 16u, 24u)) & vec4<u32>(255u);
}

fn pack(pixel: vec4<u32>) -> u32 {
    return pixel.r | (pixel.g << 8u) | (pixel.b << 16u) | (pixel.a << 24u);
}

fn selected(xy: vec2<u32>) -> f32 {
    if selection.dimensions.x == 0u { return 1.0; }
    let doc = dab.origin + vec2<i32>(xy);
    if any(doc < selection.origin.zw) { return 0.0; }
    let pt = vec2<u32>(doc) - vec2<u32>(selection.origin.zw);
    if any(pt >= selection.dimensions.yz) { return 0.0; }
    let index = pt.y * selection.dimensions.y + pt.x;
    return f32((coverage[index / 4u] >> ((index % 4u) * 8u)) & 255u) / 255.0;
}

fn brush_coverage(xy: vec2<u32>) -> f32 {
    let delta = vec2<f32>(xy) + vec2<f32>(0.5) - dab.center;
    if (dab.material.x >> 31u) != 0u {
        return material_coverage(delta, dab.radius, dab.hardness, vec2<u32>(dab.origin) + xy, dab.material.xy, dab.stamp);
    }
    let feather = dab.radius * (1.0 - dab.hardness);
    if dab.radius >= 3.0 {
        let outer = dab.radius + max(0.0, 1.0 - feather) * 0.5;
        return smoothstep(0.0, max(1.0, feather), outer - length(delta));
    }
    var covered = 0.0;
    for (var i = 0u; i < 16u; i++) {
        let sample_at = delta + vec2<f32>(f32(i % 4u), f32(i / 4u)) * 0.25 - vec2<f32>(0.375);
        let dist = length(sample_at);
        if dist <= dab.radius {
            covered += select(smoothstep(0.0, max(0.000001, feather), dab.radius - dist), 1.0, feather == 0.0);
        }
    }
    return covered / 16.0;
}

@compute @workgroup_size(8, 8)
fn horizontal(@builtin(global_invocation_id) id: vec3<u32>) {
    let diameter = dab.operation * 2u + 1u;
    if id.x >= dab.size.x || id.y >= dab.size.y + diameter - 1u { return; }
    var sum = vec4<u32>(0u);
    let base = id.y * dab.source_stride;
    for (var n = 0u; n < diameter; n++) {
        sum += channels(source_pixels[base + buffer_x(id.x + n, dab.source_columns)]);
    }
    sums[id.y * dab.size.x + id.x] = sum;
}

fn sample_brush(xy: vec2<u32>) -> vec4<u32> {
    var sum = vec4<u32>(0u);
    var divisor = 65536u;
    if dab.operation == 0u || dab.operation >= 64u {
        let f = dab.fraction;
        let inv = vec2<u32>(256u) - f;
        let row = xy.y * dab.source_stride;
        let left = row + buffer_x(xy.x, dab.source_columns);
        let right = row + buffer_x(xy.x + 1u, dab.source_columns);
        sum = channels(source_pixels[left]) * (inv.x * inv.y) +
              channels(source_pixels[right]) * (f.x * inv.y) +
              channels(source_pixels[left + dab.source_stride]) * (inv.x * f.y) +
              channels(source_pixels[right + dab.source_stride]) * (f.x * f.y);
    } else {
        let diameter = dab.operation * 2u + 1u;
        divisor = diameter * diameter;
        for (var j = 0u; j < diameter; j++) {
            sum += sums[(xy.y + j) * dab.size.x + xy.x];
        }
    }
    if dab.locked != 0u {
        if sum.a == 0u { return vec4<u32>(0u); }
        return (sum * 255u + vec4<u32>(sum.a / 2u)) / sum.a;
    }
    return (sum + vec4<u32>(divisor / 2u)) / divisor;
}

@compute @workgroup_size(8, 8)
fn paint(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= dab.size) { return; }
    let strength = brush_coverage(id.xy) * dab.strength * selected(id.xy);
    if strength <= 0.0 { return; }
    let index = id.y * dab.stride + buffer_x(id.x, dab.columns);
    let old = channels(output_pixels[index]);
    if dab.locked != 0u && old.a == 0u { return; }
    if dab.operation >= 64u {
        let opacity = u32(round(strength * 65535.0));
        var paint = channels(dab.color);
        if dab.source_stride != 0u && (dab.material.y >> 24u) != 0u {
            let picked = sample_brush(id.xy);
            let pickup = f32(dab.material.y >> 24u) * 0.01;
            let weight = pickup * f32(picked.a) / 255.0;
            let carried = vec3<f32>(picked.rgb) * f32(paint.a) / max(f32(picked.a), 1.0);
            let mixed = mix(vec3<f32>(paint.rgb), carried, weight);
            paint = vec4<u32>(vec3<u32>(round(min(mixed, vec3<f32>(f32(paint.a))))), paint.a);
        }
        let s = (paint * opacity + vec4<u32>(32767u)) / 65535u;
        output_pixels[index] = pack(blend_bytes(s, old, dab.operation - 64u, dab.locked != 0u));
        return;
    }
    let raw = sample_brush(id.xy);
    var sample_color = vec4<f32>(raw);
    if dab.locked != 0u {
        if raw.a == 0u { return; }
        sample_color *= f32(old.a) / 255.0;
    }
    let mixed = vec4<u32>(round(mix(vec4<f32>(old), sample_color, strength)));
    let alpha = select(mixed.a, old.a, dab.locked != 0u);
    output_pixels[index] = pack(vec4<u32>(min(mixed.rgb, vec3<u32>(alpha)), alpha));
}
