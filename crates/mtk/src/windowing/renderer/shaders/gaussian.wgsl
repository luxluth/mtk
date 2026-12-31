// One direction of a separable Gaussian blur, for content blurs
// (`Style::blur`) and frosted glass (`Style::backdrop_blur`). Run twice, along x then along y. The source holds
// premultiplied colors, which blur without dark fringes.
//
// The target may be smaller than the source along the blur's direction
// (`src_scale` > 1): a large blur is computed at a fraction of the
// resolution, which it does not need, and scaled back up when drawn.

struct Params {
    // Where the target's top-left corner lies in the source, in texels.
    src_origin: vec2<f32>,
    // Source texels per target pixel, on each axis.
    src_scale: vec2<f32>,
    // The source texture's size, to turn texels into UVs.
    src_size: vec2<f32>,
    // (1, 0) for the horizontal pass, (0, 1) for the vertical one.
    dir: vec2<f32>,
    // The part of the source that holds valid texels (min x, min y, max x,
    // max y): texels past it count as transparent.
    src_valid: vec4<f32>,
    // The Gaussian's standard deviation, in source texels.
    sigma: f32,
    // 1 when texels past the valid part do not count, 0 when they are
    // transparent.
    within: f32,
    _pad1: f32,
    _pad2: f32,
}

var<immediate> p: Params;

@group(0) @binding(0) var t_source: texture_2d<f32>;
@group(0) @binding(1) var s_source: sampler;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // One triangle over the whole target; the scissor keeps the used part.
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// Samples at most, each one reading two texels through the linear filter.
const MAX_PAIRS: f32 = 96.0;

fn weight(x: f32, sigma: f32) -> f32 {
    return exp(-(x * x) / (2.0 * sigma * sigma));
}

// Whether the texel centred at `t` (along the blur, at the pixel's place
// across it) lies in the valid part of the source.
fn valid(t: f32) -> bool {
    let lo = dot(p.src_valid.xy, p.dir);
    let hi = dot(p.src_valid.zw, p.dir);
    return t > lo && t < hi;
}

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let center = p.src_origin + frag.xy * p.src_scale;
    // Across the blur the position stays put; along it, texels are walked
    // from `c - reach` to `c + reach`.
    let across = center * (vec2<f32>(1.0) - p.dir);
    let c = dot(center, p.dir);
    let sigma = max(p.sigma, 1e-3);
    // Past 3 sigma the weights are negligible.
    let reach = ceil(3.0 * sigma);
    // The first texel centre in reach, and pairs of texels from it; for a
    // kernel wider than the samples allow, every pair stands for `stride`.
    let first = floor(c - reach - 0.5) + 0.5;
    let pairs = ceil((2.0 * reach + 2.0) / 2.0);
    let stride = max(1.0, ceil(pairs / MAX_PAIRS));
    let n = i32(ceil(pairs / stride));

    var sum = vec4<f32>(0.0);
    var weights = 0.0;
    for (var k = 0; k < n; k++) {
        let a = first + f32(k) * 2.0 * stride;
        let b = a + 1.0;
        let wa = weight(a - c, sigma) * stride;
        let wb = weight(b - c, sigma) * stride;
        let va = valid(a);
        let vb = valid(b);
        let counted = select(0.0, wa, va) + select(0.0, wb, vb);
        weights += mix(wa + wb, counted, p.within);
        // Both texels: one sample between them, weighted so the filter
        // gives each its own weight. One only: that texel alone.
        var t = a + wb / max(wa + wb, 1e-12);
        var w = wa + wb;
        if !vb {
            t = a;
            w = wa;
        } else if !va {
            t = b;
            w = wb;
        }
        let pos = across + p.dir * t;
        let s = textureSampleLevel(t_source, s_source, pos / p.src_size, 0.0);
        sum += select(vec4<f32>(0.0), s * w, va || vb);
    }
    return sum / max(weights, 1e-12);
}
