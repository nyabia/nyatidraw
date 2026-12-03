struct ViewportParams {
    document_x: vec4<f32>,
    document_y: vec4<f32>,
    document_size: vec4<f32>,
    workspace_light: vec4<f32>,
    workspace_dark: vec4<f32>,
};

@group(0) @binding(0)
var source_texture: texture_2d<f32>;

@group(1) @binding(0)
var source_sampler: sampler;

@group(1) @binding(1)
var<uniform> params: ViewportParams;

@vertex
fn vertex_main(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {
    let positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(positions[vertex_index], 0.0, 1.0);
}

fn checker_axis_integral(x: f32) -> f32 {
    let cell = x / 16.0;
    let pair = floor(cell / 2.0);
    let remainder = cell - pair * 2.0;
    return 16.0 * (pair + min(remainder, 1.0));
}

fn checker_light_fraction(center: vec2<f32>, width: vec2<f32>) -> f32 {
    let lo = center - width * 0.5;
    let hi = center + width * 0.5;
    let light_x = (checker_axis_integral(hi.x) - checker_axis_integral(lo.x)) / width.x;
    let light_y = (checker_axis_integral(hi.y) - checker_axis_integral(lo.y)) / width.y;
    return light_x * light_y + (1.0 - light_x) * (1.0 - light_y);
}

fn area_artwork_level(document: vec2<f32>, footprint: f32, level: i32) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(source_texture, level));
    let scale = size / params.document_size.xy;
    let start = (document - vec2(footprint * 0.5)) * scale;
    let end = (document + vec2(footprint * 0.5)) * scale;
    let last_pixel = vec2<i32>(size) - vec2(1);
    let first = clamp(vec2<i32>(floor(start)), vec2(0), last_pixel);
    let last = clamp(vec2<i32>(ceil(end)) - vec2(1), vec2(0), last_pixel);
    var sum = vec4<f32>(0.0);
    let count = last - first + vec2(1);
    for (var y = 0; y < count.y; y += 1) {
        for (var x = 0; x < count.x; x += 1) {
            let pixel = first + vec2(x, y);
            let low = select(vec2<f32>(pixel), start, pixel == vec2(0));
            let high = select(vec2<f32>(pixel + vec2(1)), end, pixel == last_pixel);
            let overlap = max(min(end, high) - max(start, low), vec2(0.0));
            sum += textureLoad(source_texture, pixel, level) * overlap.x * overlap.y;
        }
    }
    return sum / ((end.x - start.x) * (end.y - start.y));
}

fn area_artwork(document: vec2<f32>, footprint: f32) -> vec4<f32> {
    let level = min(i32(textureNumLevels(source_texture)) - 1, i32(floor(log2(footprint))));
    let coarse = area_artwork_level(document, footprint, level);
    if level == 0 {
        return coarse;
    }
    let size = vec2<f32>(textureDimensions(source_texture, level));
    let start = (document - vec2(footprint * 0.5)) * size / params.document_size.xy;
    if abs(fract(log2(footprint))) < 0.00001 && all(abs(start - round(start)) < vec2(0.00001)) {
        return coarse;
    }
    return mix(coarse, area_artwork_level(document, footprint, level - 1), 0.5);
}

@fragment
fn fragment_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let document = vec2<f32>(
        dot(params.document_x.xy, position.xy) + params.document_x.z,
        dot(params.document_y.xy, position.xy) + params.document_y.z,
    );

    let checker_cell = 16.0;
    let checker = (i32(floor(document.x / checker_cell))
        + i32(floor(document.y / checker_cell))) & 1;
    let footprint = max(length(params.document_x.xy), length(params.document_y.xy));
    let axis_aligned = (abs(params.document_x.y) < 0.000001 && abs(params.document_y.x) < 0.000001)
        || (abs(params.document_x.x) < 0.000001 && abs(params.document_y.y) < 0.000001);
    var light_fraction = select(0.0, 1.0, checker == 0);
    if footprint > 1.00001 && axis_aligned {
        light_fraction = checker_light_fraction(document, vec2(length(params.document_x.xy), length(params.document_y.xy)));
    }

    // The disposable viewport projection owns page chrome. Raster/group
    // textures retain premultiplied artwork only; neither this checkerboard nor
    // the workspace/border colors enter durable pixels.
    let outside_x = max(max(-document.x, document.x - params.document_size.x), 0.0);
    let outside_y = max(max(-document.y, document.y - params.document_size.y), 0.0);
    let beyond_x = document.x < 0.0 || document.x >= params.document_size.x;
    let beyond_y = document.y < 0.0 || document.y >= params.document_size.y;
    if beyond_x || beyond_y {
        // Convert a document-space edge distance to physical display pixels.
        // This preserves a distinct two-pixel border under pan, zoom, and
        // rotation without another pass or per-frame allocation.
        let x_pixels = outside_x
            / max(length(vec2<f32>(params.document_x.x, params.document_x.y)), 0.000001);
        let y_pixels = outside_y
            / max(length(vec2<f32>(params.document_y.x, params.document_y.y)), 0.000001);
        let edge_distance_pixels = max(x_pixels, y_pixels);
        let workspace = mix(params.workspace_dark.rgb, params.workspace_light.rgb, light_fraction);
        let border = vec3<f32>(0.0);
        return vec4<f32>(select(workspace, border, edge_distance_pixels <= 2.0), 1.0);
    }

    // Both backdrops follow document pixels without altering the source texture.
    let checker_value = mix(0.58, 0.72, light_fraction);
    let checkerboard = vec3<f32>(checker_value);
    let uv = document / params.document_size.xy;
    var artwork: vec4<f32>;
    if footprint <= 1.00001 {
        artwork = textureLoad(source_texture, vec2<i32>(floor(document)), 0);
    } else if axis_aligned {
        artwork = area_artwork(document, footprint);
    } else {
        artwork = textureSampleLevel(source_texture, source_sampler, uv, log2(footprint));
    }
    return vec4<f32>(artwork.rgb + checkerboard * (1.0 - artwork.a), 1.0);
}
