const COVERAGE_OFFSETS: array<f32, 4> = array<f32, 4>(
    0.125,
    0.375,
    0.625,
    0.875,
);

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

fn pencil_coverage(pixel: vec2<u32>, center_px: vec2<f32>, radius_px: f32, grain: vec3<u32>) -> f32 {
    let tooth = paper_tooth(pixel + grain.yz);
    let deposit = (grain.x & 65535u) - 1u;
    if (grain.x & 131072u) != 0u {
        return continuous_pencil_coverage(center_px, radius_px, pixel, deposit, tooth);
    }
    let undercoat = (grain.x >> 16u) & 1u;
    let pigment = max(deposit - min(deposit, tooth), undercoat);
    if pigment == 0u { return 0.0; }
    let center = vec2<i32>(round(center_px * 16.0));
    let radius = i32(round(radius_px * 16.0));
    var count = 0u;
    for (var y = 0; y < 4; y += 1) {
        for (var x = 0; x < 4; x += 1) {
            let delta = vec2<i32>(pixel) * 16 + vec2<i32>(2 + x * 4, 2 + y * 4) - center;
            if delta.x * delta.x + delta.y * delta.y <= radius * radius { count += 1u; }
        }
    }
    return f32(count * pigment) / 4080.0;
}

fn continuous_pencil_coverage(center_px: vec2<f32>, radius_px: f32, pixel: vec2<u32>, deposit: u32, tooth: u32) -> f32 {
    let pigment = deposit * (255u - tooth / 2u) / 255u;
    let radius = radius_px;
    let corner = vec2<f32>(pixel) - center_px;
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

fn pencil_strength(pixel: vec2<u32>, center: vec2<f32>, radius: f32, grain: vec3<u32>, opacity: f32, mask: f32) -> f32 {
    let amount = pencil_coverage(pixel, center, radius, grain);
    if amount == 0.0 { return 0.0; }
    let minimum = select(0.0, f32((grain.x >> 16u) & 1u), opacity > 0.0);
    let pigment = max(floor(amount * opacity * 255.0 + 0.5), minimum);
    return floor(pigment * mask + 0.5) / 255.0;
}

fn round_coverage(point_px: vec2<f32>, center_px: vec2<f32>, radius_px: f32, hardness: f32) -> f32 {
    // Skip coverage samples only when the entire pixel lies inside the hard core.
    let offset = point_px - center_px;
    let distance2 = dot(offset, offset);
    let outer = radius_px + 1.0;
    if distance2 > outer * outer { return 0.0; }
    let inner = radius_px * hardness - 1.0;
    if inner > 0.0 && distance2 < inner * inner {
        return 1.0;
    }
    let pixel_origin = point_px - vec2<f32>(0.5, 0.5);
    let radius_squared = radius_px * radius_px;
    var covered = 0.0;
    for (var y = 0u; y < 4u; y += 1u) {
        for (var x = 0u; x < 4u; x += 1u) {
            let point = pixel_origin + vec2<f32>(COVERAGE_OFFSETS[x], COVERAGE_OFFSETS[y]);
            let delta = point - center_px;
            let distance_squared = dot(delta, delta);
            if distance_squared <= radius_squared {
                if hardness >= 1.0 {
                    covered += 1.0;
                } else {
                    let t = clamp((1.0 - sqrt(distance_squared) / radius_px) / (1.0 - hardness), 0.0, 1.0);
                    covered += t * t * (3.0 - 2.0 * t);
                }
            }
        }
    }
    return covered / 16.0;
}
