struct PushConstants {
    screen_size: vec2<f32>,
    // Where the blurred texture lies on the screen: its top-left corner, then
    // what turns pixels from there into UVs. All zero when there is none.
    backdrop: vec4<f32>,
}
var<immediate> pc: PushConstants;

@group(0) @binding(0) var blurred_texture: texture_2d<f32>;
@group(0) @binding(1) var blurred_sampler: sampler;

// The small SVGs, premultiplied.
@group(2) @binding(0) var icons: texture_2d<f32>;
@group(2) @binding(1) var icons_sampler: sampler;

struct ColorStop {
    color: vec4<f32>,
    position: f32,
}

// A gradient's stops are a range of the scene data.
fn colorStop(range: vec2<u32>, i: u32) -> ColorStop {
    let at = range.x + i * 2u;
    return ColorStop(scene_data[at], scene_data[at + 1u].x);
}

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
    // x: vibrancy; y: the clip's shapes (see clipCoverage); z: 1 for frosted
    // glass; w: background clip.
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

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    if in.fragClipRect.z > 0.0 && in.fragClipRect.w > 0.0 {
        if in.clip_position.x < in.fragClipRect.x ||
            in.clip_position.x > in.fragClipRect.x + in.fragClipRect.z ||
            in.clip_position.y < in.fragClipRect.y ||
            in.clip_position.y > in.fragClipRect.y + in.fragClipRect.w {
            discard;
        }
    }
    let clip_alpha = clipCoverage(in.fragEffects.y, in.clip_position.xy);
    if clip_alpha <= 0.0 {
        discard;
    }
    var color = shade(in);
    color.a = color.a * clip_alpha;
    return color;
}

// The color at `t` along the gradient whose stops are `range`, which holds
// one at least.
fn gradientColor(range: vec2<u32>, t: f32) -> vec4<f32> {
    var before = colorStop(range, 0u);
    if t <= before.position {
        return before.color;
    }
    for (var i = 1u; i < range.y; i++) {
        let after = colorStop(range, i);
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

// The color at `uv` of the icon of `size` texels whose corner is `at`.
fn iconColor(at: vec2<f32>, size: vec2<f32>, uv: vec2<f32>) -> vec4<f32> {
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return vec4<f32>(0.0);
    }
    // Never past the middle of its outer texels, where the filter would mix in
    // those of its neighbors.
    let texel = at + clamp(uv * size, vec2<f32>(0.5), size - 0.5);
    let atlas_size = vec2<f32>(textureDimensions(icons));
    let c = textureSampleLevel(icons, icons_sampler, texel / atlas_size, 0.0);
    return vec4<f32>(c.rgb / max(c.a, 0.000001), c.a);
}

fn shade(in: VertexOutput) -> vec4<f32> {
    let p = in.fragP;
    let b = in.fragQuadSize * 0.5;
    // Edge softness: 0.75 screen pixels, in the box's own units.
    let aa = 0.75 * in.fragShadowParams.y;

    var base_color = in.fragColor;
    let grad_type = in.fragGradientParams.x;

    if grad_type > 2.5 {
        let size = vec2<f32>(in.fragGradientRange);
        base_color = iconColor(in.fragGradientParams.yz, size, (p + b) / in.fragQuadSize);
    } else if grad_type > 0.5 {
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
    let glass = in.fragEffects.z > 0.5 && pc.backdrop.z > 0.0;
    if !glass && in.fragShadowParams.x < 0.5 && in.fragEffects.w < 1.5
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

    // Frosted glass: the background goes over the blurred backdrop.
    if glass {
        let vibrancy = in.fragEffects.x;
        let screen_uv = (in.clip_position.xy - pc.backdrop.xy) * pc.backdrop.zw;
        let bg_sample = textureSampleLevel(blurred_texture, blurred_sampler, screen_uv, 0.0);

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

    // A background that stops at the border shares the pixels of that edge with
    // it, side by side. Any other goes on under it.
    let beside = select(1.0 - border_layer_a, 1.0, bg_clip > 0.5);
    let out_a = border_layer_a + bg_layer_a * beside;
    var boxColor = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if out_a > 0.0001 {
        let out_rgb = (in.fragBorderColor.rgb * border_layer_a + base_color.rgb * bg_layer_a * beside) / out_a;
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
