// Common to instanced paint, source-atop, erasure and destination-reading dabs.
fn ink_noise(cell: vec2<u32>) -> f32 {
    var h = (cell.x * 0x8da6b343u) ^ (cell.y * 0xd8163841u);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    return f32((h ^ (h >> 16u)) & 65535u) / 65535.0;
}

fn ink_paper(doc: vec2<u32>, grain: u32, scale: u32) -> f32 {
    if grain == 3u {
        let period = 6u * scale;
        let t = f32((doc.x + doc.y) % period) / f32(period);
        return smoothstep(0.28, 0.44, abs(t - 0.5));
    }
    if grain == 4u {
        let period = 5u * scale;
        let t = vec2<f32>(doc % vec2<u32>(period)) / f32(period);
        return 1.0 - smoothstep(0.26, 0.38, distance(t, vec2<f32>(0.5)));
    }
    let px = doc & vec2<u32>(65535u);
    let count = select(65536u / scale, (16384u / scale) * 4u, grain == 2u);
    let pos = vec2<f32>(px) * (f32(count) / 65536.0);
    let cell = vec2<u32>(pos);
    let fiber = ink_noise(cell);
    switch grain {
        case 1u: { return smoothstep(0.16, 0.91, fiber * 0.8 + ink_noise(px) * 0.2); }
        case 2u: {
            let weave = 0.23 * cos(pos.x * 1.5707963) + 0.19 * sin(pos.y * 1.5707963);
            return clamp(0.48 + weave + 0.39 * (fiber - 0.5), 0., 1.);
        }
        case 5u: { return smoothstep(0.76, 0.96, fiber); }
        default: { return 1.; }
    }
}

fn ink_footprint(p: vec2<f32>, shape: u32, seed: f32) -> f32 {
    let a = abs(p);
    switch shape {
        case 1u: { return length(max(a - vec2<f32>(0.60), vec2<f32>(0.))) + 0.77; }
        case 2u: { return length(p * vec2<f32>(1., 1.07)); }
        case 3u: {
            let y = abs(p.y + (seed - 0.5) * p.x * p.x * 0.55);
            return max(a.x, y * 2.1 + pow(a.x, 1.38));
        }
        case 4u: {
            let t = clamp((0.86 - p.y) / 1.65, 0., 1.);
            let bend = (seed - 0.5) * t * t * 0.72;
            let x = p.x - bend;
            var blades = 2.;
            for (var i = 0; i < 5; i++) {
                let n = f32(i) - 2.;
                let along = t * (1.0 + 0.088 * abs(n) + 0.17 * sin(seed * 19. + n * 3.7));
                let mid = n * (0.052 + 0.22 * t) + 0.08 * sin(7. * seed + n * 2.) * t;
                blades = min(blades, max(abs(x - mid) * 13. + along, abs(p.y) / 0.87));
            }
            return blades;
        }
        case 5u: {
            let split = (seed - 0.5) * 0.44;
            let lobe = length((p - vec2<f32>(split, -0.16)) * vec2<f32>(1.8, 1.68));
            let left = length((p - vec2<f32>(-0.46, 0.14)) * vec2<f32>(2.08, 2.9));
            let right = length((p - vec2<f32>(0.46, 0.1)) * vec2<f32>(2.3, 2.42));
            let base = length((p - vec2<f32>(0.04, 0.24)) * vec2<f32>(1.38, 3.58));
            return min(min(lobe, base), min(left, right));
        }
        case 6u: {
            let half_ray = 0.62831853;
            let theta = atan2(p.x, -p.y + 0.00001);
            let phi = abs(fract(theta / (half_ray * 2.) + 0.5) - 0.5) * (half_ray * 2.);
            return length(p) * (cos(phi) + sin(phi) * 2.67);
        }
        case 7u: { return a.x + a.y + 13.0 * a.x * a.y; }
        case 8u: {
            let theta = atan2(p.y, p.x + 0.00001);
            return length(p) / (0.72 + 0.25 * cos(5.0 * theta));
        }
        case 9u: { return max(a.x, a.y) * 1.22; }
        default: { return length(p); }
    }
}

alias Nib = array<vec4<u32>, 2>;

fn stamp_bit(stamp: Nib, c: vec2<i32>) -> f32 {
    if any(c < vec2<i32>(0)) || any(c >= vec2<i32>(16)) { return 0.; }
    let y = u32(c.y);
    return f32((stamp[y >> 3u][(y >> 1u) & 3u] >> (u32(c.x) + (y & 1u) * 16u)) & 1u);
}

fn stamp_coverage(stamp: Nib, p: vec2<f32>, softness: f32) -> f32 {
    let cell = (p + vec2<f32>(1.)) * 8. - vec2<f32>(0.5);
    let at = vec2<i32>(floor(cell));
    let t = smoothstep(vec2<f32>(0.5 - softness), vec2<f32>(0.5 + softness), fract(cell));
    let rows = vec2<f32>(
        mix(stamp_bit(stamp, at), stamp_bit(stamp, at + vec2<i32>(1, 0)), t.x),
        mix(stamp_bit(stamp, at + vec2<i32>(0, 1)), stamp_bit(stamp, at + vec2<i32>(1, 1)), t.x)
    );
    return mix(rows.x, rows.y, t.y);
}

fn material_coverage(delta: vec2<f32>, radius: f32, hardness: f32, local: vec2<u32>, spec: vec3<u32>, stamp: Nib) -> f32 {
    let shape = spec.x & 15u;
    let grain = (spec.x >> 4u) & 15u;
    let depth = f32((spec.x >> 8u) & 255u) * 0.01;
    let scale = ((spec.x >> 16u) & 15u) + 1u;
    let seed = f32((spec.x >> 20u) & 255u) / 255.;
    let theta = f32(spec.y & 65535u) * (6.2831853 / 65536.);
    let axis = vec2<f32>(cos(theta), sin(theta));
    let aspect = max(0.01, f32((spec.y >> 16u) & 255u) * 0.01);
    let p = vec2<f32>(dot(delta, axis), dot(delta, vec2<f32>(-axis.y, axis.x)) / aspect) / max(radius, 0.001);
    let d = ink_footprint(p, shape, seed);
    let aa = min(1., 0.5 / max(0.001, radius * aspect));
    let feather = max(0., 1. - hardness);
    var ink = 1. - smoothstep(1. - max(feather, aa), 1. + aa, d);
    if shape == 10u {
        let bound = abs(axis.x) + abs(axis.y);
        ink = stamp_coverage(stamp, p * bound, clamp(aa * 8. * bound + 0.5 * feather, 0.01, 0.5));
    }
    if shape == 2u {
        let fiber = sin(p.y * 33. + sin(p.x * 2.) * 0.22) * sin(p.y * 19.5);
        ink *= 0.62 + 0.38 * fiber;
    }
    if grain != 0u && depth > 0. {
        let phase = vec2<u32>(spec.z & 65535u, spec.z >> 16u);
        ink *= mix(1., ink_paper(phase + local, grain, scale), depth);
    }
    return ink * min(1., radius * radius * 3.14159 * aspect);
}
