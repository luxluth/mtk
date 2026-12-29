// `ImmediateData`, packed: see `TextureConstants` in pipelines.rs.
struct Packed {
    transform: vec4<f32>,
    image_rect: vec4<f32>,
    clip_rect: vec4<f32>,
    border_radii: vec2<u32>,
    clip_radii: vec2<u32>,
    border_color: vec2<u32>,
    shadow_color: vec2<u32>,
    pos: vec2<f32>,
    quad_size: vec2<f32>,
    translate: vec2<f32>,
    border_widths: vec2<u32>,
    shadow_offset: u32,
    shadow_size: u32,
    screen_size: u32,
    params: u32,
}

struct ImmediateData {
    pos: vec2<f32>,
    screen_size: vec2<f32>,
    quad_size: vec2<f32>,
    alpha: f32,
    // 0: straight alpha. 1: premultiplied colors (SVG rasters, pixel
    // canvases). 2: colors premultiplied in linear light, then sRGB-encoded
    // (GPU canvases drawn through an sRGB target).
    premultiplied: f32,
    border_radii: vec4<f32>, // tl, tr, br, bl
    border_color: vec4<f32>,
    shadow_color: vec4<f32>,
    border_widths: vec4<f32>, // top, right, bottom, left
    shadow_offset: vec2<f32>,
    shadow_blur: f32,
    shadow_spread: f32,
    shadow_inset: f32,
    // Where the image lands inside the box (x, y, w, h from the box's
    // top-left, in physical pixels), from its ObjectFit. w <= 0: the whole box.
    image_rect: vec4<f32>,
    // Layout-to-screen transform: linear part (a, b, c, d) and translation.
    transform: vec4<f32>,
    translate: vec2<f32>,
    // The clip rectangle (physical screen pixels) when it has round corners:
    // the scissor already clips to its box.
    clip_rect: vec4<f32>,
    // Its corner radii (tl, tr, br, bl); all zero for a square clip.
    clip_radii: vec4<f32>,
}

fn transform_lin() -> mat2x2<f32> {
    return mat2x2<f32>(imm.transform.xy, imm.transform.zw);
}

// One screen pixel in the box's own units.
fn pixel_in_local() -> f32 {
    return 1.0 / sqrt(max(abs(determinant(transform_lin())), 1e-6));
}
var<immediate> packed_imm: Packed;
// Set first thing by both entry points.
var<private> imm: ImmediateData;

fn low_high(v: u32) -> vec2<f32> {
    return vec2<f32>(f32(v & 0xffffu), f32(v >> 16u));
}

fn lengths(v: vec2<u32>) -> vec4<f32> {
    return vec4<f32>(low_high(v.x), low_high(v.y)) / 16.0;
}

fn color(v: vec2<u32>) -> vec4<f32> {
    return vec4<f32>(low_high(v.x), low_high(v.y)) / 65535.0;
}

// Two signed lengths: the shifts extend the sign.
fn signed_lengths(v: u32) -> vec2<f32> {
    let i = bitcast<i32>(v);
    return vec2<f32>(f32((i << 16u) >> 16u), f32(i >> 16u)) / 16.0;
}

fn unpack_imm() -> ImmediateData {
    let p = packed_imm;
    var d: ImmediateData;
    d.pos = p.pos;
    d.screen_size = low_high(p.screen_size);
    d.quad_size = p.quad_size;
    d.alpha = f32(p.params >> 16u) / 65535.0;
    d.premultiplied = f32(p.params & 3u);
    d.border_radii = lengths(p.border_radii);
    d.border_color = color(p.border_color);
    d.shadow_color = color(p.shadow_color);
    d.border_widths = lengths(p.border_widths);
    d.shadow_offset = signed_lengths(p.shadow_offset);
    d.shadow_blur = low_high(p.shadow_size).x / 16.0;
    d.shadow_spread = signed_lengths(p.shadow_size).y;
    d.shadow_inset = f32((p.params >> 2u) & 1u);
    d.image_rect = p.image_rect;
    d.transform = p.transform;
    d.translate = p.translate;
    d.clip_rect = p.clip_rect;
    d.clip_radii = lengths(p.clip_radii);
    return d;
}

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) fragP: vec2<f32>,
    // Constant over the quad: flat, so not interpolated per pixel.
    @location(1) @interpolate(flat) fragQuadSize: vec2<f32>,
    @location(2) @interpolate(flat) fragBorderRadii: vec4<f32>,
    @location(3) @interpolate(flat) fragAlpha: f32,
}

@group(0) @binding(0) var t_texture: texture_2d<f32>;
@group(0) @binding(1) var s_sampler: sampler;

@vertex
fn vs_main(@builtin(vertex_index) in_vertex_index: u32) -> VertexOutput {
    imm = unpack_imm();
    var positions = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0)
    );

    let offset = imm.shadow_offset;
    let blur_radius = imm.shadow_blur;
    let spread_radius = imm.shadow_spread;
    let is_inset = imm.shadow_inset > 0.5;
    let has_shadow = imm.shadow_color.a > 0.0 && (blur_radius > 0.0 || spread_radius != 0.0 || length(offset) > 0.0);

    let pad = 2.0 * max(pixel_in_local(), 1.0);
    var expand_left = pad;
    var expand_right = pad;
    var expand_top = pad;
    var expand_bottom = pad;

    if has_shadow && !is_inset {
        // 3 sigma (sigma = blur / 2): the Gaussian is invisible past it.
        let blur_ext = blur_radius * 1.5 + 1.0;
        let spread_ext = max(0.0, spread_radius);
        expand_left = max(pad, max(0.0, -offset.x) + spread_ext + blur_ext);
        expand_right = max(pad, max(0.0, offset.x) + spread_ext + blur_ext);
        expand_top = max(pad, max(0.0, -offset.y) + spread_ext + blur_ext);
        expand_bottom = max(pad, max(0.0, offset.y) + spread_ext + blur_ext);
    }

    let unit_pos = positions[in_vertex_index];
    let physical_p = vec2<f32>(
        mix(imm.pos.x - expand_left, imm.pos.x + imm.quad_size.x + expand_right, unit_pos.x),
        mix(imm.pos.y - expand_top, imm.pos.y + imm.quad_size.y + expand_bottom, unit_pos.y)
    );
    let screen_p = transform_lin() * physical_p + imm.translate;

    let logical_center = imm.pos + imm.quad_size * 0.5;
    let ndc_x = (screen_p.x / imm.screen_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_p.y / imm.screen_size.y) * 2.0;

    var out: VertexOutput;
    out.clip_position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.fragP = physical_p - logical_center;
    out.fragQuadSize = imm.quad_size;
    out.fragBorderRadii = imm.border_radii;
    out.fragAlpha = imm.alpha;
    return out;
}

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

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    imm = unpack_imm();
    var clip_alpha = 1.0;
    if any(imm.clip_radii > vec4<f32>(0.0)) {
        let half = imm.clip_rect.zw * 0.5;
        let d = sdRoundedBox(in.clip_position.xy - (imm.clip_rect.xy + half), half, imm.clip_radii);
        clip_alpha = clamp(0.5 - d, 0.0, 1.0);
    }
    var color = shade(in);
    color.a = color.a * clip_alpha;
    return color;
}

fn srgb_decode(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn srgb_encode(c: vec3<f32>) -> vec3<f32> {
    let l = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(1.055 * pow(l, vec3<f32>(1.0 / 2.4)) - 0.055, l * 12.92, l <= vec3<f32>(0.0031308));
}

fn shade(in: VertexOutput) -> vec4<f32> {
    let p = in.fragP;
    let b = in.fragQuadSize * 0.5;
    // Edge softness: 0.75 screen pixels, in the box's own units.
    let aa = 0.75 * pixel_in_local();

    var rect = vec4<f32>(0.0, 0.0, in.fragQuadSize);
    if imm.image_rect.z > 0.0 && imm.image_rect.w > 0.0 {
        rect = imm.image_rect;
    }
    let raw_uv = (p + b - rect.xy) / rect.zw;
    // Sampled unconditionally (uniform control flow), then masked: outside
    // the image rect (a contain letterbox) is transparent.
    var sampled = textureSample(t_texture, s_sampler, clamp(raw_uv, vec2<f32>(0.0), vec2<f32>(1.0)));
    // Sampled (and filtered) premultiplied, which keeps edges right when the
    // texture is scaled; back to straight alpha for the rest of the shader
    // and the blend, which would otherwise apply the alpha a second time
    // and thin every anti-aliased edge.
    if imm.premultiplied > 1.5 && sampled.a > 0.0 {
        sampled = vec4<f32>(srgb_encode(srgb_decode(sampled.rgb) / sampled.a), sampled.a);
    } else if imm.premultiplied > 0.5 && sampled.a > 0.0 {
        sampled = vec4<f32>(sampled.rgb / sampled.a, sampled.a);
    }
    let inside = all(raw_uv >= vec2<f32>(0.0)) && all(raw_uv <= vec2<f32>(1.0));
    sampled = sampled * select(0.0, 1.0, inside);

    let bw = imm.border_widths;
    let has_border = bw.x > 0.0 || bw.y > 0.0 || bw.z > 0.0 || bw.w > 0.0;
    let is_inset = imm.shadow_inset > 0.5;
    let r = in.fragBorderRadii;
    let max_r = max(max(r.x, r.y), max(r.z, r.w));
    let max_bw = max(max(bw.x, bw.y), max(bw.z, bw.w));
    let edge = max_r + max_bw + 2.0 * aa;
    if !(imm.shadow_color.a > 0.0 && is_inset) && all(abs(p) < b - vec2<f32>(edge)) {
        let a = sampled.a * in.fragAlpha;
        if a <= 0.001 {
            return vec4<f32>(0.0);
        }
        return vec4<f32>(sampled.rgb, a);
    }

    let dist = sdRoundedBox(p, b, in.fragBorderRadii);
    let outer_alpha = clamp(1.0 - smoothstep(-aa, aa, dist), 0.0, 1.0);
    var outColor = sampled;

    if has_border {
        let inner_b = b - vec2<f32>(imm.border_widths.w + imm.border_widths.y, imm.border_widths.x + imm.border_widths.z) * 0.5;
        let inner_offset = vec2<f32>(imm.border_widths.w - imm.border_widths.y, imm.border_widths.x - imm.border_widths.z) * 0.5;
        let p_inner = p - inner_offset;
        let min_border = min(min(imm.border_widths.x, imm.border_widths.y), min(imm.border_widths.z, imm.border_widths.w));
        let inner_radii = max(vec4<f32>(0.0), in.fragBorderRadii - vec4<f32>(min_border));
        let inner_dist = sdRoundedBox(p_inner, inner_b, inner_radii);
        let inner_alpha = clamp(1.0 - smoothstep(-aa, aa, inner_dist), 0.0, 1.0);

        let c1 = min(inner_alpha, outer_alpha);
        let c2 = max(0.0, outer_alpha - inner_alpha);

        let bg_a = sampled.a * c1;
        let bd_a = imm.border_color.a * c2;
        let total_a = bg_a + bd_a;

        if total_a > 0.0 {
            let rgb = (sampled.rgb * bg_a + imm.border_color.rgb * bd_a) / total_a;
            outColor = vec4<f32>(rgb, total_a);
        } else {
            outColor = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
    } else {
        outColor.a = outColor.a * outer_alpha;
    }

    let offset = imm.shadow_offset;
    let blur_radius = imm.shadow_blur;
    let spread_radius = imm.shadow_spread;

    // Box Shadow computation (Outer Drop Shadow and Inner Inset Shadow)
    var shadowColor = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if imm.shadow_color.a > 0.0 {
        if is_inset {
            // Inset Shadow calculation
            let inner_b = b - vec2<f32>(imm.border_widths.w + imm.border_widths.y, imm.border_widths.x + imm.border_widths.z) * 0.5;
            let inner_offset = vec2<f32>(imm.border_widths.w - imm.border_widths.y, imm.border_widths.x - imm.border_widths.z) * 0.5;
            let p_inner = p - inner_offset;
            let min_border = min(min(imm.border_widths.x, imm.border_widths.y), min(imm.border_widths.z, imm.border_widths.w));
            let inner_radii = max(vec4<f32>(0.0), in.fragBorderRadii - vec4<f32>(min_border));

            let hole_half = max(vec2<f32>(0.0), inner_b - vec2<f32>(spread_radius));
            let hole_radii = max(vec4<f32>(0.0), inner_radii - vec4<f32>(spread_radius));
            var s_alpha = 1.0 - shadowCoverage(p_inner - offset, hole_half, hole_radii, blur_radius, aa);

            let dist_inner = sdRoundedBox(p_inner, inner_b, inner_radii);
            let mask = clamp(1.0 - smoothstep(-aa, aa, dist_inner), 0.0, 1.0);
            s_alpha = s_alpha * imm.shadow_color.a * mask;
            shadowColor = vec4<f32>(imm.shadow_color.rgb, s_alpha);

            // Composite inset shadow over outColor background
            let tinted_rgb = mix(outColor.rgb, shadowColor.rgb, shadowColor.a);
            outColor = vec4<f32>(tinted_rgb, outColor.a);
        } else {
            // Outer Drop Shadow calculation
            var s_alpha = 0.0;
            if outer_alpha < 1.0 {
                let shadow_half = max(vec2<f32>(0.0), b + vec2<f32>(spread_radius));
                let shadow_radii = max(vec4<f32>(0.0), in.fragBorderRadii + vec4<f32>(spread_radius));
                s_alpha = shadowCoverage(p - offset, shadow_half, shadow_radii, blur_radius, aa);
            }
            s_alpha = s_alpha * imm.shadow_color.a * (1.0 - outer_alpha);
            shadowColor = vec4<f32>(imm.shadow_color.rgb, s_alpha);
        }
    }

    var final_rgb = outColor.rgb * outColor.a;
    var final_a = outColor.a;

    if !is_inset && shadowColor.a > 0.0 {
        final_rgb = outColor.rgb * outColor.a + shadowColor.rgb * shadowColor.a * (1.0 - outColor.a);
        final_a = outColor.a + shadowColor.a * (1.0 - outColor.a);
    }

    var finalColor = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if final_a > 0.001 {
        finalColor = vec4<f32>(final_rgb / final_a, final_a);
    }

    finalColor.a = finalColor.a * in.fragAlpha;
    return finalColor;
}
