struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> brush_cursor: vec4<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    var output: VertexOutput;
    let position = positions[vertex_index];
    output.position = vec4<f32>(position, 0.0, 1.0);
    output.uv = vec2<f32>((position.x + 1.0) * 0.5, (1.0 - position.y) * 0.5);
    return output;
}

fn display_color(input: VertexOutput) -> vec4<f32> {
    // The viewport pass has already made the display projection opaque and
    // selected its page/workspace colors. Presentation must not add a second
    // checkerboard or reinterpret pixels outside the document bounds.
    let artwork = textureSample(source_texture, source_sampler, input.uv);
    if brush_cursor.z == 0.0 {
        return artwork;
    }
    let edge = abs(distance(brush_cursor.xy, input.position.xy) - brush_cursor.z);
    let scale = brush_cursor.w;
    let dark = 1.0 - smoothstep(scale, 2.0 * scale, edge);
    let light = 1.0 - smoothstep(0.0, scale, edge);
    return vec4<f32>(mix(artwork.rgb * (1.0 - dark), vec3<f32>(1.0), light), artwork.a);
}

@fragment
fn fragment_main(input: VertexOutput) -> @location(0) vec4<f32> {
    return display_color(input);
}

@fragment
fn fragment_encoded(input: VertexOutput) -> @location(0) vec4<f32> {
    let linear = display_color(input);
    let encoded = select(1.055 * pow(linear.rgb, vec3<f32>(1.0 / 2.4)) - 0.055,
                         12.92 * linear.rgb, linear.rgb <= vec3<f32>(0.0031308));
    return vec4<f32>(encoded, linear.a);
}
