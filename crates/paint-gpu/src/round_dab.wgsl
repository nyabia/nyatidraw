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
        let amount = material_coverage(input.position.xy - input.center_px,
            input.radius_px, input.hardness, vec2<u32>(input.position.xy), input.grain, brush.stamp);
        if amount <= 0.0 { discard; }
        return vec4<f32>(brush.color.rgb, brush.color.a * input.opacity * selected * amount);
    }
    if input.grain.x != 0u {
        let dab_alpha = pencil_strength(vec2<u32>(input.position.xy), input.center_px,
            input.radius_px, input.grain, input.opacity, selected);
        if dab_alpha == 0.0 { discard; }
        return vec4<f32>(brush.color.rgb, brush.color.a * dab_alpha);
    }
    let coverage = round_coverage(input.position.xy, input.center_px, input.radius_px, input.hardness);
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
