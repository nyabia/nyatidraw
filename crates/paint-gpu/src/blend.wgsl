fn blend_overlap(s: u32, d: u32, a: u32, b: u32, mode: u32) -> u32 {
    switch mode {
        case 0u: { return s * b; }
        case 1u: { return s * d; }
        case 2u: { return s * b + d * a - s * d; }
        case 3u: { return min(s * b + d * a, a * b); }
        case 4u: {
            if 2u * d <= b { return 2u * s * d; }
            return a * b - 2u * (a - s) * (b - d);
        }
        default: { return s * b; }
    }
}

fn blend_bytes(s: vec4<u32>, d: vec4<u32>, mode: u32, atop: bool) -> vec4<u32> {
    let inverse = 255u - s.a;
    let overlap = vec3<u32>(
        blend_overlap(s.r, d.r, s.a, d.a, mode),
        blend_overlap(s.g, d.g, s.a, d.a, mode),
        blend_overlap(s.b, d.b, s.a, d.a, mode));
    let outside = select(s.rgb * (255u - d.a), vec3<u32>(0u), atop);
    let rgb = (outside + d.rgb * inverse + overlap + vec3<u32>(127u)) / 255u;
    var alpha = s.a + (d.a * inverse + 127u) / 255u;
    if atop { alpha = d.a; }
    return vec4<u32>(min(rgb, vec3<u32>(alpha)), alpha);
}
