struct Placement {
    input_size: vec2u,
    output_size: vec2u,
    inset: vec2u,
    columns: u32,
    scale: u32,
    edge: u32,
    count: u32,
    _padding: vec2u,
}

@group(0) @binding(0) var<uniform> params: Placement;
@group(0) @binding(1) var<storage,read> source: array<u32>;
@group(0) @binding(2) var<storage,read_write> tiles: array<u32>;

@compute @workgroup_size(8, 8)
fn place(@builtin(global_invocation_id) id: vec3u) {
    let tile = vec2u(id.z % params.columns, id.z / params.columns);
    let local = tile * params.edge + id.xy;
    let area = params.edge * params.edge;
    let index = area * id.z + id.y * params.edge + id.x;
    var rgba = 0u;
    if all(local >= params.inset) && all(local < params.inset + params.output_size) {
        let uv = ((local - params.inset) / params.scale) % params.input_size;
        rgba = source[uv.y * params.input_size.x + uv.x];
    }
    tiles[index] = rgba;
    if (id.x | id.y) == 0u {
        tiles[params.count * area + id.z] = 1u;
    }
}
