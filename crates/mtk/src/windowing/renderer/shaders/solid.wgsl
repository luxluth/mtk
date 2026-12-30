struct PushConstants {
    screen_size: vec2<f32>,
}
var<immediate> pc: PushConstants;

@group(0) @binding(0) var blurred_texture: texture_2d<f32>;
@group(0) @binding(1) var blurred_sampler: sampler;

struct ColorStop {
    color: vec4<f32>,
    position: f32,
}
// The stops of every gradient: a box's are a range of them.
@group(1) @binding(0) var<storage, read> color_stops: array<ColorStop>;

struct VertexInput {
    @builtin(vertex_index) in_vertex_index: u32,
    // x, y, w, h of the box in physical layout coordinates.
    @location(0) rect: vec4<f32>,
    // Linear part (a, b, c, d) of the layout-to-screen transform; its
    // translation is in shadow_params.yz.
    @location(1) transform: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) border_radii: vec4<f32>,
    @location(4) border_color: vec4<f32>,
    @location(5) border_widths: vec4<f32>,
    @location(6) shadow_color: vec4<f32>,
    @location(7) shadow_offset: vec4<f32>,
    @location(8) shadow_params: vec4<f32>,
    @location(9) effects: vec4<f32>,
    @location(10) clip_rect: vec4<f32>,
    @location(11) gradient_params: vec4<f32>,
    @location(12) padding_widths: vec4<f32>,
    // Its first stop, and how many there are.
    @location(13) gradient_range: vec2<u32>,
}

struct VertexOutput {
    // Everything but fragP is the same for the whole box: flat, so the GPU
    // does not interpolate it per pixel.
    @builtin(position) clip_position: vec4<f32>,
    @location(0) fragP: vec2<f32>,
    @location(1) @interpolate(flat) fragQuadSize: vec2<f32>,
    @location(2) @interpolate(flat) fragBorderRadii: vec4<f32>,
    @location(3) @interpolate(flat) fragColor: vec4<f32>,
    @location(4) @interpolate(flat) fragBorderColor: vec4<f32>,
    @location(5) @interpolate(flat) fragBorderWidths: vec4<f32>,
    @location(6) @interpolate(flat) fragShadowColor: vec4<f32>,
    @location(7) @interpolate(flat) fragShadowOffset: vec4<f32>,
    // x: inset, y: one screen pixel in local units (anti-aliasing width), w: alpha.
    @location(8) @interpolate(flat) fragShadowParams: vec4<f32>,
    // x: vibrancy; y, z: the clip's corner radii, packed (see clipRadii);
    // w: background clip.
    @location(9) @interpolate(flat) fragEffects: vec4<f32>,
    @location(10) @interpolate(flat) fragClipRect: vec4<f32>,
    @location(11) @interpolate(flat) fragGradientParams: vec4<f32>,
    @location(12) @interpolate(flat) fragPaddingWidths: vec4<f32>,
    @location(13) @interpolate(flat) fragGradientRange: vec2<u32>,
}

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var positions = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0)
    );

    let offset = in.shadow_offset.xy;
    let blur_radius = in.shadow_offset.z;
    let spread_radius = in.shadow_offset.w;
    let is_inset = in.shadow_params.x > 0.5;
    let has_shadow = in.shadow_color.a > 0.0 && (blur_radius > 0.0 || spread_radius != 0.0 || length(offset) > 0.0);

    let pos = in.rect.xy;
    let quad_size = in.rect.zw;
    // Columns (a, b) and (c, d): lin * v = (a·x + c·y, b·x + d·y).
    let lin = mat2x2<f32>(in.transform.xy, in.transform.zw);
    let translation = in.shadow_params.yz;
    // One screen pixel in the box's own units, for edges that stay one pixel
    // soft however the box is scaled.
    let aa = 1.0 / sqrt(max(abs(determinant(lin)), 1e-6));
    let pad = 2.0 * max(aa, 1.0);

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

    let unit_pos = positions[in.in_vertex_index];
    let local_p = vec2<f32>(
        mix(pos.x - expand_left, pos.x + quad_size.x + expand_right, unit_pos.x),
        mix(pos.y - expand_top, pos.y + quad_size.y + expand_bottom, unit_pos.y)
    );
    let screen_p = lin * local_p + translation;

    let logical_center = pos + quad_size * 0.5;
    let ndc_x = (screen_p.x / pc.screen_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_p.y / pc.screen_size.y) * 2.0;

    var out: VertexOutput;
    out.clip_position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.fragP = local_p - logical_center;
    out.fragQuadSize = quad_size;
    out.fragBorderRadii = in.border_radii;
    out.fragColor = in.color;
    out.fragBorderColor = in.border_color;
    out.fragBorderWidths = in.border_widths;
    out.fragShadowColor = in.shadow_color;
    out.fragShadowOffset = in.shadow_offset;
    out.fragShadowParams = vec4<f32>(in.shadow_params.x, aa, 0.0, in.shadow_params.w);
    out.fragEffects = in.effects;
    out.fragClipRect = in.clip_rect;
    out.fragGradientParams = in.gradient_params;
    out.fragGradientRange = in.gradient_range;
    out.fragPaddingWidths = in.padding_widths;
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

// Clip radii (tl, tr, br, bl, physical pixels), two per float in quarter
// pixels: see `pack_clip_radii`.
fn clipRadii(packed: vec2<f32>) -> vec4<f32> {
    let a = u32(packed.x);
    let b = u32(packed.y);
    return vec4<f32>(
        f32(a & 4095u), f32(a >> 12u), f32(b & 4095u), f32(b >> 12u)
    ) * 0.25;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    var clip_alpha = 1.0;
    if in.fragClipRect.z > 0.0 && in.fragClipRect.w > 0.0 {
        if in.clip_position.x < in.fragClipRect.x ||
            in.clip_position.x > in.fragClipRect.x + in.fragClipRect.z ||
            in.clip_position.y < in.fragClipRect.y ||
            in.clip_position.y > in.fragClipRect.y + in.fragClipRect.w {
            discard;
        }
        // A rounded clip (overflow: hidden on a rounded box), in screen
        // pixels, anti-aliased like the box's own edge.
        if in.fragEffects.y > 0.0 || in.fragEffects.z > 0.0 {
            let half = in.fragClipRect.zw * 0.5;
            let d = sdRoundedBox(
                in.clip_position.xy - (in.fragClipRect.xy + half),
                half,
                clipRadii(in.fragEffects.yz)
            );
            clip_alpha = clamp(0.5 - d, 0.0, 1.0);
            if clip_alpha <= 0.0 {
                discard;
            }
        }
    }
    var color = shade(in);
    color.a = color.a * clip_alpha;
    return color;
}

// The color at `t` along the gradient whose stops are `range`, which holds
// one at least.
fn gradientColor(range: vec2<u32>, t: f32) -> vec4<f32> {
    var before = color_stops[range.x];
    if t <= before.position {
        return before.color;
    }
    for (var i = 1u; i < range.y; i++) {
        let after = color_stops[range.x + i];
        if t < after.position {
            let span = max(after.position - before.position, 0.000001);
            // Mixed premultiplied, as in CSS: a transparent stop fades the
            // other's color out without tinting it with its own.
            let k = (t - before.position) / span;
            let a = mix(before.color.a, after.color.a, k);
            let rgb = mix(before.color.rgb * before.color.a, after.color.rgb * after.color.a, k);
            return vec4<f32>(rgb / max(a, 0.000001), a);
        }
        before = after;
    }
    return before.color;
}

fn shade(in: VertexOutput) -> vec4<f32> {
    let p = in.fragP;
    let b = in.fragQuadSize * 0.5;
    // Edge softness: 0.75 screen pixels, in the box's own units.
    let aa = 0.75 * in.fragShadowParams.y;

    var base_color = in.fragColor;
    let grad_type = in.fragGradientParams.x;

    if grad_type > 0.5 {
        var t = 0.0;
        if grad_type < 1.5 {
            // Linear. As in CSS, the angle is one on the screen, and the line
            // is as long as it takes for the ends to reach the corners.
            let rad = radians(in.fragGradientParams.y);
            let dir = vec2<f32>(sin(rad), -cos(rad));
            let line = max(dot(abs(dir), in.fragQuadSize), 0.0001);
            t = dot(p, dir) / line + 0.5;
        } else {
            // Radial, stretched with the box.
            let uv = (p + b) / in.fragQuadSize;
            let radius = max(in.fragGradientParams.w, 0.0001);
            t = length(uv - in.fragGradientParams.yz) / radius;
        }
        base_color = gradientColor(in.fragGradientRange, t);
    }

    // Fast path: most of a box's pixels sit well inside it, where the
    // edges, corners, border and an outer shadow cannot reach. Without a
    // blur, an inset shadow or a content-box clip, such a pixel is just the
    // background colour: skip the rest.
    let r = in.fragBorderRadii;
    let bw = in.fragBorderWidths;
    let edge = max(max(max(r.x, r.y), max(r.z, r.w)), max(max(bw.x, bw.y), max(bw.z, bw.w))) + 2.0 * aa;
    if in.fragEffects.x <= 0.0 && in.fragShadowParams.x < 0.5 && in.fragEffects.w < 1.5
        && all(abs(p) < b - vec2<f32>(edge)) {
        let a = base_color.a * in.fragShadowParams.w;
        if a <= 0.001 {
            return vec4<f32>(0.0);
        }
        return vec4<f32>(base_color.rgb, a);
    }

    let dist = sdRoundedBox(p, b, in.fragBorderRadii);

    // Outer edge alpha (smooth anti-aliasing)
    let outer_alpha = clamp(1.0 - smoothstep(-aa, aa, dist), 0.0, 1.0);

    let vibrancy = in.fragEffects.x;

    // Frosted Glass Vibrancy sampling
    if vibrancy > 0.0 {
        let screen_uv = in.clip_position.xy / pc.screen_size;
        let bg_sample = textureSample(blurred_texture, blurred_sampler, screen_uv);

        let luma = dot(bg_sample.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let vibrant_rgb = mix(vec3<f32>(luma), bg_sample.rgb, 1.0 + vibrancy * 0.75);
        let tinted_rgb = mix(vibrant_rgb, base_color.rgb, base_color.a);

        base_color = vec4<f32>(tinted_rgb, 1.0);
    }

    let border_widths = in.fragBorderWidths;
    let has_border = border_widths.x > 0.0 || border_widths.y > 0.0 || border_widths.z > 0.0 || border_widths.w > 0.0;
    let bg_clip = in.fragEffects.w;

    var inner_alpha = outer_alpha;
    if has_border {
        let inner_b = b - vec2<f32>(border_widths.w + border_widths.y, border_widths.x + border_widths.z) * 0.5;
        let inner_offset = vec2<f32>(border_widths.w - border_widths.y, border_widths.x - border_widths.z) * 0.5;

        let p_inner = p - inner_offset;
        let inner_radii = max(vec4<f32>(0.0), in.fragBorderRadii - vec4<f32>(
            max(border_widths.x, border_widths.w),
            max(border_widths.x, border_widths.y),
            max(border_widths.z, border_widths.y),
            max(border_widths.z, border_widths.w)
        ));
        let inner_dist = sdRoundedBox(p_inner, max(vec2<f32>(0.0), inner_b), inner_radii);
        inner_alpha = clamp(1.0 - smoothstep(-aa, aa, inner_dist), 0.0, 1.0);
    }

    var bg_coverage = outer_alpha;
    if bg_clip > 0.5 && bg_clip < 1.5 {
        // PaddingBox (clip == 1.0)
        bg_coverage = min(inner_alpha, outer_alpha);
    } else if bg_clip >= 1.5 && bg_clip < 2.5 {
        // ContentBox (clip == 2.0)
        let insets = border_widths + in.fragPaddingWidths;
        let content_b = b - vec2<f32>(insets.w + insets.y, insets.x + insets.z) * 0.5;
        let content_offset = vec2<f32>(insets.w - insets.y, insets.x - insets.z) * 0.5;

        let p_content = p - content_offset;
        let content_radii = max(vec4<f32>(0.0), in.fragBorderRadii - vec4<f32>(
            max(insets.x, insets.w),
            max(insets.x, insets.y),
            max(insets.z, insets.y),
            max(insets.z, insets.w)
        ));
        let content_dist = sdRoundedBox(p_content, max(vec2<f32>(0.0), content_b), content_radii);
        let content_alpha = clamp(1.0 - smoothstep(-aa, aa, content_dist), 0.0, 1.0);
        bg_coverage = min(content_alpha, outer_alpha);
    } else if bg_clip >= 2.5 {
        // Text (clip == 3.0): background is clipped to text glyphs, suppress container quad fill
        bg_coverage = 0.0;
    }

    let border_mask = select(0.0, clamp(outer_alpha - inner_alpha, 0.0, 1.0), has_border);

    let bg_layer_a = base_color.a * bg_coverage;
    let border_layer_a = in.fragBorderColor.a * border_mask;

    let out_a = border_layer_a + bg_layer_a * (1.0 - border_layer_a);
    var boxColor = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if out_a > 0.0001 {
        let out_rgb = (in.fragBorderColor.rgb * border_layer_a + base_color.rgb * bg_layer_a * (1.0 - border_layer_a)) / out_a;
        boxColor = vec4<f32>(out_rgb, out_a);
    }

    let offset = in.fragShadowOffset.xy;
    let blur_radius = in.fragShadowOffset.z;
    let spread_radius = in.fragShadowOffset.w;
    let is_inset = in.fragShadowParams.x > 0.5;
    let alpha = in.fragShadowParams.w;

    // Box Shadow computation (Outer Drop Shadow and Inner Inset Shadow)
    var shadowColor = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if in.fragShadowColor.a > 0.0 {
        if is_inset {
            // Inset Shadow calculation
            let inner_b = b - vec2<f32>(border_widths.w + border_widths.y, border_widths.x + border_widths.z) * 0.5;
            let inner_offset = vec2<f32>(border_widths.w - border_widths.y, border_widths.x - border_widths.z) * 0.5;
            let p_inner = p - inner_offset;
            let inner_radii = max(vec4<f32>(0.0), in.fragBorderRadii - vec4<f32>(
                max(border_widths.x, border_widths.w),
                max(border_widths.x, border_widths.y),
                max(border_widths.z, border_widths.y),
                max(border_widths.z, border_widths.w)
            ));

            // CSS inset shadow: everything outside the padding box, shrunk by
            // the spread and moved by the offset, blurred, seen through the
            // padding box.
            let hole_half = max(vec2<f32>(0.0), inner_b - vec2<f32>(spread_radius));
            let hole_radii = max(vec4<f32>(0.0), inner_radii - vec4<f32>(spread_radius));
            var s_alpha = 1.0 - shadowCoverage(p_inner - offset, hole_half, hole_radii, blur_radius, aa);

            let dist_inner = sdRoundedBox(p_inner, inner_b, inner_radii);
            let mask = clamp(1.0 - smoothstep(-aa, aa, dist_inner), 0.0, 1.0);
            s_alpha = s_alpha * in.fragShadowColor.a * mask;
            shadowColor = vec4<f32>(in.fragShadowColor.rgb, s_alpha);

            // Composite inset shadow over boxColor background
            let tinted_rgb = mix(boxColor.rgb, shadowColor.rgb, shadowColor.a);
            boxColor = vec4<f32>(tinted_rgb, boxColor.a);
        } else {
            // Outer Drop Shadow calculation
            // CSS outer shadow: the border box grown by the spread (radii
            // grow with it), moved by the offset, blurred; never drawn
            // under the box itself.
            // Pixels fully inside the box show no shadow: skip the integral.
            var s_alpha = 0.0;
            if outer_alpha < 1.0 {
                let shadow_half = max(vec2<f32>(0.0), b + vec2<f32>(spread_radius));
                let shadow_radii = max(vec4<f32>(0.0), in.fragBorderRadii + vec4<f32>(spread_radius));
                s_alpha = shadowCoverage(p - offset, shadow_half, shadow_radii, blur_radius, aa);
            }

            s_alpha = s_alpha * in.fragShadowColor.a * (1.0 - outer_alpha);
            shadowColor = vec4<f32>(in.fragShadowColor.rgb, s_alpha);
        }
    }

    // Composite: Box over Drop Shadow
    var final_rgb = boxColor.rgb * boxColor.a;
    var final_a = boxColor.a;

    if !is_inset && shadowColor.a > 0.0 {
        final_rgb = boxColor.rgb * boxColor.a + shadowColor.rgb * shadowColor.a * (1.0 - boxColor.a);
        final_a = boxColor.a + shadowColor.a * (1.0 - boxColor.a);
    }

    var finalColor = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if final_a > 0.001 {
        finalColor = vec4<f32>(final_rgb / final_a, final_a);
    }

    finalColor.a = finalColor.a * alpha;
    return finalColor;
}
