// What the shaders of boxes, textures and text share: it is appended to each.

// Gradient stops and clip shapes: see scene_data.rs.
@group(1) @binding(0) var<storage, read> scene_data: array<vec4<f32>>;

// Signed distance to a box of half-size `b` with corner radii `r_in` (tl, tr,
// br, bl). Radii shrink the CSS way: when two adjacent ones add up to more
// than their side, all four scale by the same factor, so one corner may span
// the whole side when its neighbour is square.
fn sdRoundedBox(p: vec2<f32>, b: vec2<f32>, r_in: vec4<f32>) -> f32 {
    let size = 2.0 * b;
    // Sums along the top, bottom, left and right sides.
    let sums = vec4<f32>(r_in.x + r_in.y, r_in.w + r_in.z, r_in.x + r_in.w, r_in.y + r_in.z);
    let ratios = vec4<f32>(size.x, size.x, size.y, size.y) / max(sums, vec4<f32>(1e-6));
    let f = clamp(min(min(ratios.x, ratios.y), min(ratios.z, ratios.w)), 0.0, 1.0);
    let r = max(r_in, vec4<f32>(0.0)) * f;

    let q = abs(p) - b;
    var d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
    // Past a corner's centre on both axes, the corner's circle is the edge.
    // The scaled radii keep those four regions apart.
    let v_tl = vec2<f32>(-b.x + r.x - p.x, -b.y + r.x - p.y);
    let v_tr = vec2<f32>(p.x - (b.x - r.y), -b.y + r.y - p.y);
    let v_br = vec2<f32>(p.x - (b.x - r.z), p.y - (b.y - r.z));
    let v_bl = vec2<f32>(-b.x + r.w - p.x, p.y - (b.y - r.w));
    d = select(d, length(v_tl) - r.x, all(v_tl > vec2<f32>(0.0)));
    d = select(d, length(v_tr) - r.y, all(v_tr > vec2<f32>(0.0)));
    d = select(d, length(v_br) - r.z, all(v_br > vec2<f32>(0.0)));
    d = select(d, length(v_bl) - r.w, all(v_bl > vec2<f32>(0.0)));
    return d;
}

// ---------------------------------------------------------------------------
// Box shadows, CSS-style: the rounded box blurred by a Gaussian of
// sigma = blur / 2. Closed form along x (erf) and a 4-sample integral along y,
// after Evan Wallace, "Fast rounded rectangle shadows".
// ---------------------------------------------------------------------------

fn gaussian(x: f32, sigma: f32) -> f32 {
    let pi = 3.141592653589793;
    return exp(-(x * x) / (2.0 * sigma * sigma)) / (sqrt(2.0 * pi) * sigma);
}

fn erf2(x: vec2<f32>) -> vec2<f32> {
    let s = sign(x);
    let a = abs(x);
    var r = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
    r = r * r;
    return s - s / (r * r);
}

// Coverage of one horizontal slice of the box at height y.
fn shadowX(x: f32, y: f32, sigma: f32, corner: f32, half: vec2<f32>) -> f32 {
    let delta = min(half.y - corner - abs(y), 0.0);
    let curved = half.x - corner + sqrt(max(0.0, corner * corner - delta * delta));
    let integral = 0.5 + 0.5 * erf2((x + vec2<f32>(-curved, curved)) * (sqrt(0.5) / sigma));
    return integral.y - integral.x;
}

// Blurred coverage (0..1) at `p`, relative to the centre of a box of
// half-size `half` with per-corner radii `r` (tl, tr, br, bl).
fn blurredBox(p: vec2<f32>, half: vec2<f32>, r: vec4<f32>, sigma: f32) -> f32 {
    let rad = select(vec2<f32>(r.x, r.w), vec2<f32>(r.y, r.z), p.x > 0.0);
    let corner = min(select(rad.x, rad.y, p.y > 0.0), min(half.x, half.y));
    let low = p.y - half.y;
    let high = p.y + half.y;
    let start = clamp(-3.0 * sigma, low, high);
    let end = clamp(3.0 * sigma, low, high);
    let step = (end - start) / 4.0;
    var y = start + step * 0.5;
    var value = 0.0;
    for (var i = 0; i < 4; i++) {
        value += shadowX(p.x, p.y - y, sigma, corner, half) * gaussian(y, sigma) * step;
        y += step;
    }
    return value;
}

// Coverage of the (possibly spread) shadow shape: blurred when sigma is
// meaningful, a sharp anti-aliased edge otherwise.
fn shadowCoverage(p: vec2<f32>, half: vec2<f32>, r: vec4<f32>, blur_radius: f32, aa: f32) -> f32 {
    if half.x <= 0.0 || half.y <= 0.0 {
        return 0.0;
    }
    if blur_radius > 0.5 {
        return clamp(blurredBox(p, half, r, blur_radius * 0.5), 0.0, 1.0);
    }
    return clamp(1.0 - smoothstep(-aa, aa, sdRoundedBox(p, half, r)), 0.0, 1.0);
}

// How much of the pixel at `p` (its centre, on the screen) the shapes from
// `first` on let through: 0 to 1. Each one links to the next, the clip around
// it; 0 is none. A shape is a rounded box, maybe turned or skewed.
fn clipCoverage(first: f32, p: vec2<f32>) -> f32 {
    var coverage = 1.0;
    var link = u32(first);
    while link != 0u {
        let at = link - 1u;
        let lin = scene_data[at];
        let place = scene_data[at + 1u];
        let radii = scene_data[at + 2u];
        let rest = scene_data[at + 3u];

        // From the screen to the box's own space, around its centre.
        let to_local = mat2x2<f32>(lin.xy, lin.zw);
        let q = to_local * p + place.xy;
        let half = place.zw;
        let d = sdRoundedBox(q, half, radii);
        // How much the distance changes over a pixel.
        var pixel = rest.y;
        if pixel <= 0.0 {
            // Not the same in every direction.
            let dx = sdRoundedBox(q + to_local[0], half, radii) - d;
            let dy = sdRoundedBox(q + to_local[1], half, radii) - d;
            pixel = max(length(vec2<f32>(dx, dy)), 1e-6);
        }
        // Not multiplied: clips often share an edge, which would thin.
        coverage = min(coverage, clamp(0.5 - d / pixel, 0.0, 1.0));
        if coverage <= 0.0 {
            return 0.0;
        }
        link = u32(rest.x);
    }
    return coverage;
}
