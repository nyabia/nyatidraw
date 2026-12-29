struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) center_px: vec2<f32>,
    @location(1) @interpolate(flat) radius_px: f32,
    @location(2) @interpolate(flat) opacity: f32,
    @location(3) @interpolate(flat) hardness: f32,
    @location(4) @interpolate(flat) grain: vec3<u32>,
};

struct BrushUniforms {
    color: vec4<f32>,
    stamp: Nib,
}
@group(0) @binding(0)
var<uniform> brush: BrushUniforms;

struct SelectionCoordinates {
    dimensions: vec4<u32>, // enabled, width, height, reserved
    origin: vec4<i32>,
};
@group(1) @binding(0) var<uniform> selection: SelectionCoordinates;
@group(1) @binding(1) var<storage, read> selection_bits: array<u32>;

const QUAD: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(-1.0, -1.0),
    vec2<f32>( 1.0, -1.0),
    vec2<f32>(-1.0,  1.0),
    vec2<f32>(-1.0,  1.0),
    vec2<f32>( 1.0, -1.0),
    vec2<f32>( 1.0,  1.0),
);

const COVERAGE_OFFSETS: array<f32, 4> = array<f32, 4>(
    0.125,
    0.375,
    0.625,
    0.875,
);

@vertex
fn vertex_main(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) center_ndc: vec2<f32>,
    @location(1) radius_ndc: vec2<f32>,
    @location(2) opacity: f32,
    @location(3) center_px: vec2<f32>,
    @location(4) radius_px: f32,
    @location(5) hardness: f32,
    @location(6) grain: vec3<u32>,
) -> VertexOutput {
    let local = QUAD[vertex_index];
    var output: VertexOutput;
    output.position = vec4<f32>(center_ndc + local * radius_ndc, 0.0, 1.0);
    output.center_px = center_px;
    output.radius_px = radius_px;
    output.opacity = opacity;
    output.hardness = hardness;
    output.grain = grain;
    return output;
}

// Pencil v3: fixed procedural paper, 1/16 px shape grid. Keep this integer
// contract in sync with crates/brush/src/pencil.rs, not with UI/view coordinates.
fn paper_tooth(pixel: vec2<u32>) -> u32 {
    var value = (pixel.x * 0x9e3779b9u) ^ (pixel.y * 0x85ebca6bu) ^ 0x4e594154u;
    value ^= value >> 16u;
    value *= 0x7feb352du;
    value ^= value >> 15u;
    value *= 0x846ca68bu;
    value ^= value >> 16u;
    return value >> 24u;
}

fn pencil_coverage(input: VertexOutput) -> f32 {
    let pixel = vec2<u32>(floor(input.position.xy));
    let tooth = paper_tooth(pixel + input.grain.yz);
    let deposit = (input.grain.x & 65535u) - 1u;
    if (input.grain.x & 131072u) != 0u {
        return continuous_pencil_coverage(input, pixel, deposit, tooth);
    }
    let undercoat = (input.grain.x >> 16u) & 1u;
    let pigment = max(deposit - min(deposit, tooth), undercoat);
    if pigment == 0u { return 0.0; }
    let center = vec2<i32>(round(input.center_px * 16.0));
    let radius = i32(round(input.radius_px * 16.0));
    var count = 0u;
    for (var y = 0; y < 4; y += 1) {
        for (var x = 0; x < 4; x += 1) {
            let delta = vec2<i32>(pixel) * 16 + vec2<i32>(2 + x * 4, 2 + y * 4) - center;
            if delta.x * delta.x + delta.y * delta.y <= radius * radius { count += 1u; }
        }
    }
    return f32(count * pigment) / 4080.0;
}

fn continuous_pencil_coverage(input: VertexOutput, pixel: vec2<u32>, deposit: u32, tooth: u32) -> f32 {
    let pigment = deposit * (255u - tooth / 2u) / 255u;
    let radius = input.radius_px;
    let corner = vec2<f32>(pixel) - input.center_px;
    var area = 0.0;
    if radius < 1.0 {
        let low = max(corner.y, -radius);
        let high = min(corner.y + 1.0, radius);
        let step = max(high - low, 0.0) / 8.0;
        for (var index = 0; index < 8; index += 1) {
            let ordinate = low + (f32(index) + 0.5) * step;
            let half_width = sqrt(max(radius * radius - ordinate * ordinate, 0.0));
            area += max(min(corner.x + 1.0, half_width) - max(corner.x, -half_width), 0.0) * step;
        }
    } else {
        for (var y = 0u; y < 4u; y += 1u) {
            for (var x = 0u; x < 4u; x += 1u) {
                let delta = corner + vec2<f32>(COVERAGE_OFFSETS[x], COVERAGE_OFFSETS[y]);
                if dot(delta, delta) <= radius * radius { area += 1.0 / 16.0; }
            }
        }
    }
    return floor(clamp(area, 0.0, 1.0) * f32(pigment) * 16.0 + 0.5) / 4080.0;
}

fn shade_dab(input: VertexOutput) -> vec4<f32> {
    var selected = 1.0;
    if selection.dimensions.x != 0u {
        let document = vec2<i32>(floor(input.position.xy)) + selection.origin.xy;
        if any(document < selection.origin.zw) { discard; }
        let point = vec2<u32>(document) - vec2<u32>(selection.origin.zw);
        if any(point >= selection.dimensions.yz) { discard; }
        let index = point.y * selection.dimensions.y + point.x;
        selected = f32((selection_bits[index / 4u] >> ((index % 4u) * 8u)) & 255u) / 255.0;
        if selected == 0.0 { discard; }
    }
    if (input.grain.x & 0x80000000u) != 0u {
        let origin = vec2<u32>(input.grain.z & 65535u, input.grain.z >> 16u);
        let amount = material_coverage(input.position.xy - input.center_px,
            input.radius_px, input.hardness, origin + vec2<u32>(input.position.xy), input.grain.xy, brush.stamp);
        if amount <= 0.0 { discard; }
        return vec4<f32>(brush.color.rgb, brush.color.a * input.opacity * selected * amount);
    }
    if input.grain.x != 0u {
        let coverage = pencil_coverage(input);
        if coverage == 0.0 { discard; }
        let minimum = select(0.0, f32((input.grain.x >> 16u) & 1u), input.opacity > 0.0);
        let pigment = max(floor(coverage * input.opacity * 255.0 + 0.5), minimum);
        let dab_alpha = floor(pigment * selected + 0.5) / 255.0;
        return vec4<f32>(brush.color.rgb, brush.color.a * dab_alpha);
    }
    // Skip coverage samples only when the entire pixel lies inside the hard core.
    let offset = input.position.xy - input.center_px;
    let distance2 = dot(offset, offset);
    let outer = input.radius_px + 1.0;
    if distance2 > outer * outer { discard; }
    let inner = input.radius_px * input.hardness - 1.0;
    if inner > 0.0 && distance2 < inner * inner {
        return vec4<f32>(brush.color.rgb, brush.color.a * input.opacity * selected);
    }
    let pixel_origin = input.position.xy - vec2<f32>(0.5, 0.5);
    let radius_squared = input.radius_px * input.radius_px;
    var covered = 0.0;
    for (var y = 0u; y < 4u; y += 1u) {
        for (var x = 0u; x < 4u; x += 1u) {
            let point = pixel_origin + vec2<f32>(COVERAGE_OFFSETS[x], COVERAGE_OFFSETS[y]);
            let delta = point - input.center_px;
            let distance_squared = dot(delta, delta);
            if distance_squared <= radius_squared {
                if input.hardness >= 1.0 {
                    covered += 1.0;
                } else {
                    let t = clamp((1.0 - sqrt(distance_squared) / input.radius_px) / (1.0 - input.hardness), 0.0, 1.0);
                    covered += t * t * (3.0 - 2.0 * t);
                }
            }
        }
    }

    let coverage = covered / 16.0;
    if coverage == 0.0 {
        discard;
    }

    return vec4<f32>(
        brush.color.rgb,
        brush.color.a * input.opacity * coverage * selected,
    );
}

@fragment
fn fragment_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let straight = shade_dab(input);
    return vec4<f32>(straight.rgb, floor(straight.a * 255.0 + 0.5) / 255.0);
}

@fragment
fn fragment_alpha_locked(input: VertexOutput) -> @location(0) vec4<f32> {
    let straight = shade_dab(input);
    return vec4<f32>(straight.rgb * straight.a, straight.a);
}
