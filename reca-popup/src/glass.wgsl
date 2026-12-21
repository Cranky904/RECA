// RECA frosted-glass pill/circle shader for Rune `El::shader`.
//
// Draws the rounded pill/circle SDF with:
//   - base tint (Hyprland blurs behind the surface via layer_rule)
//   - vertical sheen gradient
//   - all 11 animated/textured Decor styles
//   - liquid/clear inner refraction band
//   - plain / specular / hairline / holo rims + state-colored edge
//   - soft drop shadow (for obsidian / slate / mist)
//   - soft voice-activity speaking halo in the accent colour
//
// Uniform layout (packed via ShaderUniforms):
//   0..3   : pill_w, pill_h, radius, edge_width
//   4..7   : tint_rgba (sRGB)
//   8..11  : sheen_top, sheen_mid, sheen_bot, has_sheen
//   12..15 : sheen_ink_rgb, rim_kind (0=plain, 1=specular, 2=hairline, 3=holo)
//   16..19 : edge_rgba (sRGB)
//   20..23 : accent_rgb, decor_kind (0..11)
//   24..27 : has_shadow, has_band, force_edge, voice_glow
//   28     : opacity (the whole glass fades in and out with the popup)

const PI: f32 = 3.14159265359;
const TAU: f32 = 6.28318530718;

fn sd_rounded_box(p: vec2<f32>, hb: vec2<f32>, r: f32) -> f32 {
    let rr = min(r, min(hb.x, hb.y));
    let q = abs(p) - (hb - vec2<f32>(rr));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
}

fn over_srgb(dst: vec4<f32>, src_rgb: vec3<f32>, src_a: f32) -> vec4<f32> {
    let a = clamp(src_a, 0.0, 1.0);
    let out_a = a + dst.a * (1.0 - a);
    if (out_a <= 0.0001) {
        return vec4<f32>(0.0);
    }
    let out_rgb = (src_rgb * a + dst.rgb * dst.a * (1.0 - a)) / out_a;
    return vec4<f32>(out_rgb, out_a);
}

fn hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn light_rgb(c: vec3<f32>, t: f32) -> vec3<f32> {
    return mix(c, vec3<f32>(1.0), t);
}

fn lighter_rgb(c: vec3<f32>, factor: f32) -> vec3<f32> {
    return min(c * factor, vec3<f32>(1.0));
}

fn holo_color(u: f32) -> vec3<f32> {
    let c0 = vec3<f32>(0.490, 0.827, 0.988); // #7DD3FC
    let c1 = vec3<f32>(0.655, 0.545, 0.980); // #A78BFA
    let c2 = vec3<f32>(0.941, 0.671, 0.988); // #F0ABFC
    let c3 = vec3<f32>(0.992, 0.902, 0.541); // #FDE68A
    let c4 = vec3<f32>(0.369, 0.918, 0.831); // #5EEAD4
    let f = fract(u) * 5.0;
    if (f < 1.0) { return mix(c0, c1, f); }
    if (f < 2.0) { return mix(c1, c2, f - 1.0); }
    if (f < 3.0) { return mix(c2, c3, f - 2.0); }
    if (f < 4.0) { return mix(c3, c4, f - 3.0); }
    return mix(c4, c0, f - 4.0);
}

fn bubble_color(u: f32) -> vec3<f32> {
    let c0 = vec3<f32>(0.941, 0.671, 0.988); // #F0ABFC
    let c1 = vec3<f32>(0.490, 0.827, 0.988); // #7DD3FC
    let c2 = vec3<f32>(0.525, 0.937, 0.675); // #86EFAC
    let c3 = vec3<f32>(0.992, 0.902, 0.541); // #FDE68A
    let f = fract(u) * 4.0;
    if (f < 1.0) { return mix(c0, c1, f); }
    if (f < 2.0) { return mix(c1, c2, f - 1.0); }
    if (f < 3.0) { return mix(c2, c3, f - 2.0); }
    return mix(c3, c0, f - 3.0);
}

fn spectrum_color(x: f32) -> vec4<f32> {
    if (x <= 0.0 || x >= 1.0) { return vec4<f32>(0.0); }
    let c1 = vec3<f32>(0.957, 0.247, 0.369); // #F43F5E
    let c2 = vec3<f32>(0.961, 0.620, 0.043); // #F59E0B
    let c3 = vec3<f32>(0.992, 0.878, 0.278); // #FDE047
    let c4 = vec3<f32>(0.290, 0.871, 0.502); // #4ADE80
    let c5 = vec3<f32>(0.220, 0.741, 0.973); // #38BDF8
    let c6 = vec3<f32>(0.545, 0.361, 0.965); // #8B5CF6
    let env = smoothstep(0.0, 0.15, x) * smoothstep(1.0, 0.85, x);
    var rgb = c1;
    if (x < 0.30) { rgb = mix(c1, c2, clamp((x - 0.15) / 0.15, 0.0, 1.0)); }
    else if (x < 0.45) { rgb = mix(c2, c3, (x - 0.30) / 0.15); }
    else if (x < 0.60) { rgb = mix(c3, c4, (x - 0.45) / 0.15); }
    else if (x < 0.75) { rgb = mix(c4, c5, (x - 0.60) / 0.15); }
    else { rgb = mix(c5, c6, clamp((x - 0.75) / 0.15, 0.0, 1.0)); }
    return vec4<f32>(rgb, env * 0.38);
}

fn eval_decor(decor_kind: i32, lp: vec2<f32>, sz: vec2<f32>, accent: vec3<f32>, t: f32) -> vec4<f32> {
    var col = vec4<f32>(0.0);
    let lu = lp / max(sz, vec2<f32>(1.0));

    if (decor_kind == 1) {
        // Aurora: 3 drifting soft blue/violet/cyan orbs.
        let phase = (t / 14.0) * TAU;
        let cols = array<vec3<f32>, 3>(
            vec3<f32>(0.231, 0.510, 0.965),
            vec3<f32>(0.545, 0.361, 0.965),
            vec3<f32>(0.024, 0.714, 0.831),
        );
        let xs = array<f32, 3>(0.18, 0.62, 0.88);
        let ys = array<f32, 3>(0.55, 0.35, 0.75);
        let ss = array<f32, 3>(0.9, 0.8, 0.7);
        let ps = array<f32, 3>(0.0, 2.1, 4.2);
        for (var i = 0; i < 3; i = i + 1) {
            let cx = sz.x * (xs[i] + 0.10 * sin(phase + ps[i]));
            let cy = sz.y * (ys[i] + 0.25 * cos(phase * 1.3 + ps[i]));
            let rad = max(sz.y * 1.4, 60.0) * ss[i] * 0.55;
            let dist = length(lp - vec2<f32>(cx, cy));
            let a = exp(-(dist * dist) / (2.0 * rad * rad)) * 0.42;
            col = over_srgb(col, cols[i], a);
        }
        return col;
    }

    if (decor_kind == 2) {
        // Grain: fine film grain at 7% opacity.
        let v = hash21(floor(lp * u_rune.scale));
        return vec4<f32>(vec3<f32>(v), 0.07);
    }

    if (decor_kind == 3) {
        // Starlight: R2 low-discrepancy twinkling 4-point stars.
        let count = i32(clamp(round(sz.x * sz.y / 700.0), 6.0, 36.0));
        for (var i = 0; i < 36; i = i + 1) {
            if (i >= count) { break; }
            let fi = f32(i);
            let fx = fract(0.5 + fi * 0.7548776662);
            let fy = fract(0.5 + fi * 0.5698402910);
            let star_sz = 3.5 + f32((i * 7) % 5) * 0.9;
            let center = vec2<f32>(6.0 + fx * max(sz.x - 12.0, 1.0), 5.0 + fy * max(sz.y - 10.0, 1.0));
            let d = abs(lp - center) / (star_sz * 0.5);
            // 4-point astroid star: sqrt(x) + sqrt(y) <= 1
            let astroid = sqrt(d.x) + sqrt(d.y);
            if (astroid < 1.3) {
                let cov = smoothstep(1.05, 0.75, astroid);
                let period = 2.4 + f32((i * 397) % 2400) * 0.001;
                let tw = 0.15 + 0.80 * pow(0.5 + 0.5 * sin(t * (TAU / period) + fi * 1.7), 2.5);
                let sc = select(lighter_rgb(accent, 1.35), lighter_rgb(accent, 1.9), (i % 3) == 0);
                col = over_srgb(col, sc, cov * tw);
            }
        }
        return col;
    }

    if (decor_kind == 4) {
        // Tide: two soft waves rolling along the bottom.
        let phase = (t / 6.0) * TAU;
        let y1 = sz.y * 0.62 + 5.0 * sin(lu.x * PI * 3.0 + phase);
        let y2 = sz.y * 0.74 + 4.0 * sin(lu.x * PI * 4.0 + phase + 2.2);
        let w1 = smoothstep(y1 - 8.0, y1 + 8.0, lp.y);
        let w2 = smoothstep(y2 - 7.0, y2 + 7.0, lp.y);
        col = over_srgb(col, accent, w1 * 0.45);
        col = over_srgb(col, lighter_rgb(accent, 1.5), w2 * 0.30);
        return col;
    }

    if (decor_kind == 5) {
        // Bubble: rotating conical thin-film gradient.
        let center = sz * vec2<f32>(0.3, 0.2);
        let d = lp - center;
        let ang = atan2(d.y, d.x) / TAU + t / 20.0;
        return vec4<f32>(bubble_color(ang), 0.22);
    }

    if (decor_kind == 6) {
        // Shimmer: angled glint sweeping across every 3.9s.
        let cycle = t % 3.9;
        if (cycle < 1.3) {
            let u = cycle / 1.3;
            let eased = select(1.0 - pow(-2.0 * u + 2.0, 2.0) * 0.5, 2.0 * u * u, u < 0.5);
            let pos = mix(-0.4, 1.4, eased) * sz.x;
            let ang = 22.0 * PI / 180.0;
            let dx = (lp.x - pos) * cos(ang) + (lp.y - sz.y * 0.5) * sin(ang);
            let half_w = max(40.0, sz.y * 0.9) * 0.5;
            let glint = 1.0 - smoothstep(0.0, half_w, abs(dx));
            return vec4<f32>(1.0, 1.0, 1.0, glint * 0.16);
        }
        return vec4<f32>(0.0);
    }

    if (decor_kind == 7) {
        // Ember: 3 warm breathing glows rising from below.
        let cols = array<vec3<f32>, 3>(
            vec3<f32>(0.976, 0.451, 0.086), // #F97316
            vec3<f32>(0.937, 0.267, 0.267), // #EF4444
            vec3<f32>(0.961, 0.620, 0.043), // #F59E0B
        );
        let xs = array<f32, 3>(0.3, 0.7, 0.5);
        let ss = array<f32, 3>(1.0, 0.85, 0.6);
        let ds = array<f32, 3>(3.2, 4.1, 2.7);
        for (var i = 0; i < 3; i = i + 1) {
            let cx = sz.x * xs[i];
            let cy = sz.y * 0.95;
            let rad = max(sz.y * 1.2, 56.0) * ss[i] * 0.55;
            let dist = length(lp - vec2<f32>(cx, cy));
            let breath = 0.35 + 0.40 * (0.5 + 0.5 * sin(t * PI / ds[i]));
            let a = exp(-(dist * dist) / (2.0 * rad * rad)) * breath * 0.75;
            col = over_srgb(col, cols[i], a);
        }
        return col;
    }

    if (decor_kind == 8) {
        // Retro: CRT scanlines every 3pt + slow rolling refresh bar.
        let phosphor = lighter_rgb(accent, 1.3);
        let scan = select(0.0, 0.07, (lp.y % 3.0) < 1.0);
        col = over_srgb(col, phosphor, scan);
        let roll = mix(-0.3, 1.3, fract(t / 3.8)) * sz.y;
        let bar_h = max(14.0, sz.y * 0.35) * 0.5;
        let bar = (1.0 - smoothstep(0.0, bar_h, abs(lp.y - roll))) * 0.08;
        col = over_srgb(col, phosphor, bar);
        return col;
    }

    if (decor_kind == 9) {
        // Lava: 6 rising/falling metaball blobs that melt together.
        let phase = (t / 16.0) * TAU;
        let xs = array<f32, 6>(0.10, 0.26, 0.42, 0.58, 0.74, 0.90);
        let ss = array<f32, 6>(0.95, 0.75, 0.90, 0.70, 0.85, 0.75);
        let ks = array<f32, 6>(1.0, 2.0, 1.0, 2.0, 1.0, 2.0);
        let ps = array<f32, 6>(0.0, 1.7, 3.1, 4.4, 5.6, 2.5);
        var field = 0.0;
        var tint_mix = 0.0;
        for (var i = 0; i < 6; i = i + 1) {
            let cx = sz.x * xs[i];
            let cy = sz.y * (0.75 + 0.45 * sin(phase * ks[i] + ps[i]));
            let r = max(sz.y, 40.0) * ss[i] * 0.38;
            let d2 = dot(lp - vec2<f32>(cx, cy), lp - vec2<f32>(cx, cy)) + 16.0;
            let contrib = (r * r) / d2;
            field += contrib;
            if ((i % 2) == 1) {
                tint_mix += contrib;
            }
        }
        let mask = smoothstep(0.75, 1.25, field);
        let c = mix(accent, lighter_rgb(accent, 1.45), clamp(tint_mix / max(field, 0.001), 0.0, 1.0));
        return vec4<f32>(c, mask * 0.42);
    }

    if (decor_kind == 10) {
        // Prism: tilted rainbow spectrum beam drifting back and forth.
        let pos = mix(0.15, 0.85, 0.5 - 0.5 * cos(t * PI / 7.0)) * sz.x;
        let ang = -28.0 * PI / 180.0;
        let dx = (lp.x - pos) * cos(ang) + (lp.y - sz.y * 0.5) * sin(ang);
        let w = max(46.0, sz.y * 0.8);
        let u = (dx + w * 0.5) / w;
        return spectrum_color(u);
    }

    if (decor_kind == 11) {
        // Fireflies: swaying rising glowing dots.
        let count = i32(clamp(round(sz.x / 30.0), 5.0, 18.0));
        let fly_col = lighter_rgb(accent, 1.6);
        for (var i = 0; i < 18; i = i + 1) {
            if (i >= count) { break; }
            let fi = f32(i);
            let lane = fract(0.5 + fi * 0.7548776662);
            let period = 6.0 + f32((i * 1373) % 5000) * 0.001;
            let life = fract(t / period + fi * 0.381966);
            let fx = 8.0 + lane * max(sz.x - 16.0, 1.0) + 6.0 * sin(life * PI * 4.0 + fi);
            let fy = sz.y + 6.0 - life * (sz.y + 12.0);
            let dist = length(lp - vec2<f32>(fx, fy));
            let op = sin(life * PI) * (0.55 + 0.45 * sin(life * PI * 9.0 + fi));
            let halo = smoothstep(6.0, 0.0, dist) * 0.20 * op;
            let core = smoothstep(2.0, 1.0, dist) * op;
            col = over_srgb(col, fly_col, halo + core);
        }
        return col;
    }

    return col;
}

@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let pill_w = rune_param(0u);
    let pill_h = rune_param(1u);
    let radius = rune_param(2u);
    let edge_w = rune_param(3u);

    let tint = vec4<f32>(rune_param(4u), rune_param(5u), rune_param(6u), rune_param(7u));
    let sheen_top = rune_param(8u);
    let sheen_mid = rune_param(9u);
    let sheen_bot = rune_param(10u);
    let has_sheen = rune_param(11u);

    let sheen_ink = vec3<f32>(rune_param(12u), rune_param(13u), rune_param(14u));
    let rim_kind = i32(round(rune_param(15u)));

    let edge_col = vec4<f32>(rune_param(16u), rune_param(17u), rune_param(18u), rune_param(19u));
    let accent = vec3<f32>(rune_param(20u), rune_param(21u), rune_param(22u));
    let decor_kind = i32(round(rune_param(23u)));

    let has_shadow = rune_param(24u);
    let has_band = rune_param(25u);
    let force_edge = rune_param(26u);
    let voice_glow = rune_param(27u);
    let opacity = clamp(rune_param(28u), 0.0, 1.0);

    let p = in.uv * u_rune.size;
    let center = u_rune.size * 0.5;
    let hb = vec2<f32>(pill_w, pill_h) * 0.5;
    let rel = p - center;
    let d = sd_rounded_box(rel, hb, radius);

    var out = vec4<f32>(0.0);

    // Soft outer drop shadow (obsidian, slate, mist).
    if (has_shadow > 0.5 && d > -1.0) {
        let d_sh = sd_rounded_box(rel - vec2<f32>(0.0, 2.0), hb, radius);
        if (d_sh > 0.0) {
            let sh = exp(-d_sh * 0.16) * 0.24;
            out = over_srgb(out, vec3<f32>(0.0), sh);
        }
    }

    // Soft speaking halo around the pill while voice is active.
    // Keep outer alpha under Hyprland's `ignore_alpha = 0.25` blur threshold
    // so the compositor never cuts a hard blur ring around the glow.
    if (voice_glow > 0.004 && d > 0.0) {
        let halo = exp(-(d * d) / (2.0 * 64.0)) * voice_glow * 0.24;
        out = over_srgb(out, light_rgb(accent, 0.2), halo);
    }

    // Inside the glass pill.
    let inside = smoothstep(0.6, -0.6, d);
    if (inside > 0.001) {
        let lp = rel + hb;
        let sz = vec2<f32>(pill_w, pill_h);
        let lu = clamp(lp / max(sz, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));

        var glass = tint;

        // Vertical sheen gradient.
        if (has_sheen > 0.5) {
            var s_val = 0.0;
            if (lu.y < 0.45) {
                s_val = mix(sheen_top, sheen_mid, lu.y / 0.45);
            } else {
                s_val = mix(sheen_mid, sheen_bot, (lu.y - 0.45) / 0.55);
            }
            let s_rgb = select(sheen_ink, vec3<f32>(0.0), s_val < 0.0);
            glass = over_srgb(glass, s_rgb, abs(s_val));
        }

        // Animated / textured decoration.
        if (decor_kind > 0) {
            let dec = eval_decor(decor_kind, lp, sz, accent, u_rune.time);
            glass = over_srgb(glass, dec.rgb, dec.a);
        }

        // Liquid / clear inner refraction band.
        if (has_band > 0.5 && d > -11.0) {
            let band_mask = smoothstep(-10.0, -2.5, d) * smoothstep(0.5, -1.0, d);
            let diag = clamp(lu.x * 0.5 + lu.y * 0.5, 0.0, 1.0);
            var ba = 0.0;
            if (diag < 0.35) { ba = mix(0.34, 0.06, diag / 0.35); }
            else if (diag < 0.70) { ba = mix(0.06, 0.04, (diag - 0.35) / 0.35); }
            else { ba = mix(0.04, 0.22, (diag - 0.70) / 0.30); }
            glass = over_srgb(glass, vec3<f32>(1.0), ba * band_mask * 0.75);
        }

        // Rim stroke (1.3pt inside the outline).
        let rim_mask = smoothstep(-2.0, -0.9, d) * smoothstep(0.5, -0.3, d);
        if (rim_kind == 1 && rim_mask > 0.001) {
            // Specular rim.
            let proj = clamp((lp.x * 0.6 + lp.y * 1.4) / max(sz.x * 0.36 + sz.y * 1.96, 1.0), 0.0, 1.0);
            var ra = 0.0;
            if (proj < 0.30) { ra = mix(0.95, 0.18, proj / 0.30); }
            else if (proj < 0.65) { ra = mix(0.18, 0.08, (proj - 0.30) / 0.35); }
            else { ra = mix(0.08, 0.60, (proj - 0.65) / 0.35); }
            glass = over_srgb(glass, vec3<f32>(1.0), ra * rim_mask);
        } else if (rim_kind == 2 && rim_mask > 0.001) {
            // Hairline top-lit rim.
            var ra = 0.0;
            if (lu.y < 0.5) { ra = mix(0.30, 0.06, lu.y / 0.5); }
            else { ra = mix(0.06, 0.10, (lu.y - 0.5) / 0.5); }
            glass = over_srgb(glass, vec3<f32>(1.0), ra * rim_mask);
        } else if (rim_kind == 3 && rim_mask > 0.001) {
            // Holo rotating conical rim.
            let ang = atan2(rel.y, rel.x) / TAU + u_rune.time / 9.0;
            glass = over_srgb(glass, holo_color(ang), rim_mask * 0.92);
        }

        // Plain rim or state-override edge (hands-free, speaking glow, hover).
        if (rim_kind == 0 || force_edge > 0.5) {
            let ew = max(edge_w, 1.0);
            let e_mask = smoothstep(-(ew + 0.6), -(ew - 0.3), d) * smoothstep(0.6, -0.3, d);
            glass = over_srgb(glass, edge_col.rgb, edge_col.a * e_mask);
        }

        out = over_srgb(out, glass.rgb, glass.a * inside);
    }

    return rune_from_srgb(vec4<f32>(out.rgb, out.a * opacity));
}
