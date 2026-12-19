// One direction of a separable Gaussian blur, for content blurs
// (`Style::blur`). Run twice, along x then along y. The source holds
// premultiplied colors, which blur without dark fringes.

struct Params {
    // Where the target's top-left pixel lies in the source, in texels.
    src_origin: vec2<f32>,
    // The source texture's size, to turn texels into UVs.
    src_size: vec2<f32>,
    // The part of the source that holds valid texels, from its top-left:
    // samples past it count as transparent.
    src_valid: vec2<f32>,
    // (1, 0) for the horizontal pass, (0, 1) for the vertical one.
    dir: vec2<f32>,
    // The Gaussian's standard deviation, in texels.
    sigma: f32,
    _pad0: f32,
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

// Taps on each side at most: wider kernels step over texels, which the
// linear filter and the blur itself smooth over.
const MAX_TAPS: f32 = 64.0;

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let center = frag.xy + p.src_origin;
    let sigma = max(p.sigma, 1e-3);
    // Past 3 sigma the weights are negligible.
    let reach = ceil(3.0 * sigma);
    let taps = min(reach, MAX_TAPS);
    let step = reach / taps;
    let n = i32(taps);

    var sum = vec4<f32>(0.0);
    var weights = 0.0;
    for (var k = -n; k <= n; k++) {
        let offset = f32(k) * step;
        let w = exp(-(offset * offset) / (2.0 * sigma * sigma));
        let pos = center + p.dir * offset;
        // Texel centres inside the valid part only: a sample between the
        // last valid texel and the next would filter in what lies past it.
        let inside = all(pos >= vec2<f32>(0.5)) && all(pos <= p.src_valid - vec2<f32>(0.5));
        let c = textureSampleLevel(t_source, s_source, pos / p.src_size, 0.0);
        sum += select(vec4<f32>(0.0), c, inside) * w;
        weights += w;
    }
    return sum / weights;
}
