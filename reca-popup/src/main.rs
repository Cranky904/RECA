//! RECA's Rune GPU-rendered Wayland layer-shell popup (`reca-popup`).
//!
//! Driven over stdin by the RECA daemon with one JSON object per line, and
//! writes `{"event":"dismiss"}\n` to stdout when the user clicks a reply.

mod glyphs;
mod markdown;
mod outputs;
#[cfg(feature = "preview")]
mod preview;
mod state;
mod styles;

use std::io::{BufRead, Write};
use std::sync::OnceLock;
use std::time::Duration;

use rune::{
    Align, Anim, App, AppSpec, Color, Cursor, Cx, DisplayTarget, El, ElementShader, ExclusiveZone,
    Family, KeyPolicy, NativeDisplayId, OverlayHandle, OverlayInput, OverlayOptions, OverlaySpec,
    RunOptions, ScreenEdge, ScrollPos, ScrollSpec, ShaderSpec, ShaderStatus, ShaderUniforms,
    TextStyle, Tx, WaylandLayer, WindowSpec, canvas, col, el, row, text,
};

use state::{
    Incoming, MAX_TEXT_W, Mode, PopupState, SPARK_W, STRETCH_TEXT_W, SURFACE_H, SURFACE_W,
    WAVEFORM_BARS,
};
use styles::{light_rgb, lighter_rgb, mix_rgba, srgb_color};

const GLASS_WGSL: &str = include_str!("glass.wgsl");
const REPLY_FONT: TextStyle = TextStyle::new(14.0, 500.0).family(Family::Named(
    "Inter, DejaVu Sans, Noto Sans Symbols 2, Noto Sans CJK JP, Unifont",
));
/// Padding around the pill in the shader element for outer shadow and speaking halo.
const HALO_PAD: f32 = 24.0;

static GLASS_SHADER: OnceLock<ShaderSpec> = OnceLock::new();
static OVERLAY_HANDLE: OnceLock<OverlayHandle<PopupState>> = OnceLock::new();

fn glass_shader() -> &'static ShaderSpec {
    GLASS_SHADER.get_or_init(|| ShaderSpec::new(GLASS_WGSL))
}

fn emit_dismiss() {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(b"{\"event\":\"dismiss\"}\n");
    let _ = out.flush();
}

struct CliArgs {
    surface: String,
    accent: String,
}

fn parse_args() -> CliArgs {
    let mut surface = String::from("classic");
    let mut accent = String::from("#3B82F6");
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--surface" => {
                surface = args[i + 1].clone();
                i += 2;
            }
            "--accent" => {
                accent = args[i + 1].clone();
                i += 2;
            }
            _ => i += 1,
        }
    }
    CliArgs { surface, accent }
}

/// Animation pace: the popup's motion is soft and slow, so 60 frames a
/// second look the same as the monitor's full rate (often 100–165 Hz) for
/// a fraction of the work.
const FRAME: Duration = Duration::from_micros(16_667);

fn poll(s: &mut PopupState, now: f64, tx: &mut Tx) -> bool {
    // A frame that comes early (the monitor refreshes faster than FRAME)
    // changes nothing and asks to be woken on time instead.
    if let Some(last) = s.last_tick {
        let early = FRAME.as_secs_f64() - (now - last);
        if (s.animating || s.needs_continuous_frames()) && early > 0.002 {
            tx.wake_after(Duration::from_secs_f64(early));
            return false;
        }
    }
    let keep_going = s.tick(now);
    // Unmapped once the fade-out ends.
    if let Some(handle) = OVERLAY_HANDLE.get() {
        sync_surface(s, handle);
    }
    if keep_going {
        tx.wake_after(FRAME);
    }
    keep_going
}

/// Maps the layer surface while there is something to show and unmaps it
/// once the glass has faded out. Runs on the event thread only.
fn sync_surface(s: &mut PopupState, handle: &OverlayHandle<PopupState>) {
    let want = s.mode.is_shown() || s.is_visually_visible();
    if s.surface_shown != Some(want) {
        s.surface_shown = Some(want);
        if want {
            // Each show maps a fresh surface on Wayland, so it can land on
            // the monitor the user is working on.
            if let Some(global) = s.output {
                handle.set_display(DisplayTarget::Native(NativeDisplayId::Wayland(global)));
            }
            handle.show();
        } else {
            handle.hide();
        }
    }
}

fn build_glass_uniforms(s: &PopupState) -> ShaderUniforms {
    let tint = s.style.resolved_tint(s.accent_rgb);
    let (s_top, s_mid, s_bot, has_sheen) = match s.style.sheen {
        Some([a, b, c]) => (a, b, c, 1.0),
        None => (0.0, 0.0, 0.0, 0.0),
    };
    let sheen_ink = s.style.sheen_ink(s.accent_rgb);
    let resting_edge = [1.0, 1.0, 1.0, s.style.rim_alpha];

    let (edge_col, edge_w, force_edge) = if s.mode == Mode::Listening {
        let hf = light_rgb(s.accent_rgb, 0.17);
        let base = mix_rgba(resting_edge, [hf[0], hf[1], hf[2], 0.90], s.hands_free_edge);
        let glow_c = light_rgb(s.accent_rgb, 0.28);
        let edge = mix_rgba(base, [glow_c[0], glow_c[1], glow_c[2], 1.0], s.voice.glow);
        let ew = (1.0 + 0.5 * s.hands_free_edge).max(1.0 + 0.5 * s.voice.glow);
        let force = s.hands_free_edge > 0.01 || s.voice.glow > 0.01;
        (edge, ew, if force { 1.0 } else { 0.0 })
    } else if s.hover_edge > 0.01 {
        let hover = [1.0, 1.0, 1.0, 0.32];
        (mix_rgba(resting_edge, hover, s.hover_edge), 1.0, 1.0)
    } else {
        (resting_edge, 1.0, 0.0)
    };

    ShaderUniforms::new()
        .vec4([s.pill_w, s.pill_h, s.pill_r, edge_w])
        .vec4(tint)
        .vec4([s_top, s_mid, s_bot, has_sheen])
        .vec4([
            sheen_ink[0],
            sheen_ink[1],
            sheen_ink[2],
            s.style.rim as u8 as f32,
        ])
        .vec4(edge_col)
        .vec4([
            s.accent_rgb[0],
            s.accent_rgb[1],
            s.accent_rgb[2],
            s.style.decor as u8 as f32,
        ])
        .vec4([
            if s.style.shadow { 1.0 } else { 0.0 },
            if s.style.band { 1.0 } else { 0.0 },
            force_edge,
            s.voice.glow * s.glass_opacity,
        ])
        // `dim` doesn't reach custom shaders, so the glass fades itself.
        .vec4([s.glass_opacity, 0.0, 0.0, 0.0])
}

fn listening_content(s: &PopupState, ink: Color, accent: Color, visibility: f32) -> El {
    let dot_scale = 1.0 + s.smooth_level * 0.7;
    let dot_size = 9.0 * dot_scale;
    let dot = row().key("listen-dot-box").size(16.0, 26.0).center().child(
        el().key("listen-dot")
            .size(dot_size, dot_size)
            .radius(dot_size * 0.5)
            .fill(accent),
    );

    let bars = (0..WAVEFORM_BARS).map(|i| {
        let v = s.smooth_bars[i];
        let h = 3.0 + v * 23.0;
        let op = 0.35 + 0.65 * (i as f32 / (WAVEFORM_BARS - 1) as f32);
        el().key(format!("bar-{i}"))
            .size(3.0, h)
            .radius(1.5)
            .fill(ink.alpha(op))
    });

    let waveform = row()
        .key("waveform")
        .h(26.0)
        .gap(2.0)
        .center_y()
        .children(bars);

    row()
        .key("listening")
        .absolute(0.0, 0.0)
        .size(s.pill_w, s.pill_h)
        .center()
        .gap(12.0)
        .child(dot)
        .child(waveform)
        // `dim` reaches only the children added before it.
        .dim(visibility)
}

/// RECA's star shapes in the current accent, parsed once instead of every
/// frame the spark animates.
struct SparkShapes {
    accent: [f32; 3],
    big: rune::Shape,
    small: rune::Shape,
    glow_big: rune::Shape,
    glow_small: rune::Shape,
}

thread_local! {
    static SPARK_SHAPES: std::cell::RefCell<Option<SparkShapes>> =
        const { std::cell::RefCell::new(None) };
}

fn spark_shapes(
    s: &PopupState,
    accent: Color,
    glow_col: Color,
) -> (rune::Shape, rune::Shape, rune::Shape, rune::Shape) {
    SPARK_SHAPES.with(|cell| {
        let mut cached = cell.borrow_mut();
        if cached
            .as_ref()
            .is_none_or(|shapes| shapes.accent != s.accent_rgb)
        {
            let small_col = srgb_color(lighter_rgb(s.accent_rgb, 1.25), 1.0);
            *cached = Some(SparkShapes {
                accent: s.accent_rgb,
                big: glyphs::big_star_shape(accent),
                small: glyphs::small_star_shape(small_col),
                glow_big: glyphs::big_star_shape(glow_col),
                glow_small: glyphs::small_star_shape(glow_col),
            });
        }
        let shapes = cached.as_ref().expect("just filled");
        (
            shapes.big.clone(),
            shapes.small.clone(),
            shapes.glow_big.clone(),
            shapes.glow_small.clone(),
        )
    })
}

fn working_content(s: &PopupState, accent: Color, glow_col: Color, visibility: f32) -> El {
    let (big_scale, big_rot, small_scale, small_op, glow_op) = s.spark_frame();
    let (big_shape, small_shape, glow_big_shape, glow_small_shape) =
        spark_shapes(s, accent, glow_col);
    let unit = 40.0 / 330.0;

    // The spark moves every frame on its own keyframes. Rune would ease each
    // transform change on a spring of its own, lagging behind and drawing
    // at the monitor's full rate, so they land at once (`Anim::INSTANT`).
    // Alpha goes through `dim`, which is static and cheap; new shape colours
    // every frame would be re-tessellated.

    // Big star: centered around (240, 272) in 512x512 artwork → offset in 40x40 box.
    let big_w = 280.0 * unit;
    let big_cx = 20.0 + (240.0 - 258.0) * unit;
    let big_cy = 20.0 + (272.0 - 254.0) * unit;
    let big = canvas(big_shape)
        .key("spark-big")
        .absolute(big_cx - big_w * 0.5, big_cy - big_w * 0.5)
        .size(big_w, big_w)
        .scale(big_scale)
        .scale_motion(Anim::INSTANT)
        .rotate(big_rot)
        .rotate_motion(Anim::INSTANT);

    // Small star: centered around (372, 140) in 512x512 artwork.
    let sm_w = 88.0 * unit;
    let sm_cx = 20.0 + (372.0 - 258.0) * unit;
    let sm_cy = 20.0 + (140.0 - 254.0) * unit;
    let small = canvas(small_shape)
        .key("spark-small")
        .absolute(sm_cx - sm_w * 0.5, sm_cy - sm_w * 0.5)
        .size(sm_w, sm_w)
        .scale(small_scale)
        .scale_motion(Anim::INSTANT)
        .dim(small_op);

    // Soft Gaussian star-shaped glow behind the stars, breathing with the
    // big star like the Qt glow (shadowOpacity 0.45–1).
    let glow_big = canvas(glow_big_shape)
        .key("spark-glow-big")
        .absolute(big_cx - big_w * 0.5, big_cy - big_w * 0.5)
        .size(big_w, big_w)
        .scale(big_scale)
        .scale_motion(Anim::INSTANT)
        .rotate(big_rot)
        .rotate_motion(Anim::INSTANT);
    let glow_small = canvas(glow_small_shape)
        .key("spark-glow-small")
        .absolute(sm_cx - sm_w * 0.5, sm_cy - sm_w * 0.5)
        .size(sm_w, sm_w)
        .scale(small_scale)
        .scale_motion(Anim::INSTANT)
        .dim(small_op);
    let glow_layer = el()
        .key("spark-glow")
        .absolute(0.0, 0.0)
        .size(40.0, 40.0)
        .blur(6.5)
        .child(glow_big)
        .child(glow_small)
        .dim(glow_op);

    let spark = el()
        .key("spark")
        .size(40.0, 40.0)
        .child(glow_layer)
        .child(big)
        .child(small);

    row()
        .key("working")
        .absolute(s.spark_x(), 0.0)
        .size(s.pill_w.min(SPARK_W), s.pill_h)
        .center()
        .scale(s.spark_scale)
        .scale_motion(Anim::INSTANT)
        .child(spark)
        .dim(visibility)
}

/// What RECA heard, so a misunderstanding shows right away.
fn heard_content(s: &PopupState, ink: Color, visibility: f32) -> El {
    let words = text(s.heard.clone())
        .key(format!("heard-text-{}", s.heard_generation))
        .w(s.heard_width())
        .truncate_fade()
        .font(REPLY_FONT)
        .color(ink.alpha(0.72));
    // Next to the spark, wherever that is on its way.
    row()
        .key("heard")
        .absolute(s.spark_x() + SPARK_W, 0.0)
        .size(s.heard_width(), s.pill_h)
        .center_y()
        .child(words)
        .dim(visibility * s.heard_opacity)
}

fn heard_measure(s: &PopupState) -> El {
    text(s.heard.clone())
        .key(format!("heard-measure-{}", s.heard_generation))
        .absolute(0.0, 0.0)
        .single_line()
        .font(REPLY_FONT)
        .color(Color::TRANSPARENT)
        .on_layout(|st: &mut PopupState, rect| st.sync_measured_heard(rect[2]))
}

fn reply_content(s: &PopupState, ink: Color, warning: Color, visibility: f32) -> El {
    let text_color = if s.text_is_error { warning } else { ink };
    let align = if s.single_line {
        Align::Center
    } else {
        Align::Start
    };
    let reply_text = s
        .rich
        .element()
        .key(format!("reply-text-{}", s.text_generation))
        .w(s.reply_w)
        .wrap()
        .align(align)
        .font(REPLY_FONT)
        .color(text_color);

    let mut scroller = col()
        .key(format!("reply-scroll-{}", s.reply_generation))
        .size(s.reply_w, s.reply_h)
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|st: &mut PopupState, pos: ScrollPos, _tx| {
            st.scroll_offset = pos.offset[1];
            st.scroll_max = pos.max[1];
        })
        .child(reply_text);

    if s.overflowing {
        scroller = scroller.scroll_edge_fade(18.0);
    }

    // The words of a growing reply are where they'll be in the end, and show
    // as the bubble makes room; other replies come once it has.
    let ((x, y), (w, h)) = if s.growing {
        let (w, h, _) = s.target_pill();
        (
            ((w - s.reply_w) * 0.5, (h - s.reply_h) * 0.5),
            (s.reply_w, s.reply_h),
        )
    } else {
        ((0.0, 0.0), (s.pill_w, s.pill_h))
    };
    row()
        .key("reply-box")
        .absolute(x, y)
        .size(w, h)
        .center()
        .child(scroller)
        .dim(visibility)
}

/// A slim thumb on a long reply's right edge showing where in it you are;
/// brighter while the pointer is over the bubble.
fn scroll_thumb(s: &PopupState, visibility: f32) -> Option<El> {
    if !s.overflowing || s.scroll_max <= 1.0 {
        return None;
    }
    let view_h = s.reply_h;
    let track = view_h - 4.0;
    let thumb_h = (track * view_h / (view_h + s.scroll_max)).max(18.0);
    let progress = (s.scroll_offset / s.scroll_max).clamp(0.0, 1.0);
    let top = (s.pill_h - view_h) * 0.5 + 2.0 + (track - thumb_h) * progress;
    let alpha = if s.hovered { 0.42 } else { 0.22 };
    Some(
        el().key("reply-thumb")
            .absolute(s.pill_w - 11.0, top)
            .size(3.0, thumb_h)
            .radius(1.5)
            .fill(Color::WHITE.alpha(alpha))
            .dim(visibility),
    )
}

/// An invisible copy of the reply laid out at its natural width (up to the
/// bubble's usual or `stretched` maximum); the two size the bubble. The visible text has a fixed
/// width, so measuring it would only echo the estimate back.
fn reply_measure(s: &PopupState, stretched: bool) -> El {
    s.to_measure()
        .invisible()
        .key(format!("reply-measure-{stretched}-{}", s.text_generation))
        .absolute(0.0, 0.0)
        .max_w(if stretched {
            STRETCH_TEXT_W
        } else {
            MAX_TEXT_W
        })
        .wrap()
        .font(REPLY_FONT)
        .on_layout(move |st: &mut PopupState, rect| {
            st.sync_measured_reply(stretched, rect[2], rect[3]);
        })
}

fn badge_view(s: &PopupState, pill_x: f32, pill_y: f32) -> Option<El> {
    if s.badge.opacity <= 0.01 || s.badge.drawn.is_empty() {
        return None;
    }
    let glyph_col = srgb_color(light_rgb(s.accent_rgb, 0.2), 1.0);
    let shape = glyphs::badge_shape(&s.badge.drawn, glyph_col)?;
    // On the edge of the spark's circle, also when the pill is wider.
    let circle = s.pill_w + (SPARK_W - s.pill_w) * s.heard_opacity;
    let bx = pill_x + (s.pill_w - circle) * 0.5 * (1.0 - s.heard_opacity) + circle * 0.854 - 12.0;
    let by = pill_y + s.pill_h * 0.5 + s.pill_h * 0.354 - 12.0;

    Some(
        row()
            .key("tool-badge")
            .absolute(bx, by)
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .fill(srgb_color([0.07, 0.08, 0.11], 0.90))
            .border(1.0, Color::WHITE.alpha(0.18))
            .scale(s.badge.scale)
            .scale_motion(Anim::INSTANT)
            .child(
                canvas(shape)
                    .key("tool-badge-glyph")
                    .size(13.0, 13.0)
                    .dim(s.badge.glyph_opacity),
            )
            .dim(s.badge.opacity),
    )
}

pub fn view(s: &PopupState, cx: &mut Cx<PopupState>) -> El {
    // Every value here is already animated by `PopupState::tick`; Rune's own
    // springs on top would lag behind it and keep drawing at the monitor's
    // full rate.
    let mut root = el().key("root").w_full().h_full().instant_changes();
    if !s.is_visually_visible() {
        return root;
    }

    let ink = srgb_color([0.945, 0.961, 0.976], 1.0); // #F1F5F9
    let warning = srgb_color([0.988, 0.647, 0.647], 1.0); // #FCA5A5
    let accent = srgb_color(s.accent_rgb, 1.0);
    let glow_col = srgb_color(light_rgb(s.accent_rgb, 0.2), 1.0);

    let pill_x = ((SURFACE_W - s.pill_w) * 0.5).round();
    // Leave HALO_PAD below the pill inside the layer surface so the speaking
    // halo and soft drop shadow never clip against the bottom window edge.
    let pill_y = SURFACE_H - s.pill_h - HALO_PAD;

    // Glass backdrop + effects + halo + shadow rendered in one WGSL pass.
    let mut shader = ElementShader::new(glass_shader()).uniforms(build_glass_uniforms(s));
    if s.style.is_animated() {
        shader = shader.with_clock();
    }
    let glass_bg = el()
        .key("glass-shader")
        .absolute(pill_x - HALO_PAD, pill_y - HALO_PAD)
        .size(s.pill_w + HALO_PAD * 2.0, s.pill_h + HALO_PAD * 2.0)
        // Grows from the pill's bottom edge, not the middle of its halo.
        .origin(0.5, (HALO_PAD + s.pill_h) / (s.pill_h + HALO_PAD * 2.0))
        .scale(s.glass_scale)
        .scale_motion(Anim::INSTANT)
        .shader(shader);

    // Interactive pill content layer (only `.hit()` when showing a reply/error).
    let mut pill = el()
        .key("pill-content")
        .absolute(pill_x, pill_y)
        .size(s.pill_w, s.pill_h)
        .radius(s.pill_r)
        .clip_rounded(s.pill_r)
        .origin(0.5, 1.0)
        .scale(s.glass_scale)
        .scale_motion(Anim::INSTANT);

    if s.mode.is_speaking() && s.mode.is_shown() {
        pill = pill
            .hit()
            .cursor(Cursor::Pointer)
            .on_hover_change(|st: &mut PopupState, hovered, _tx| {
                st.hovered = hovered;
                st.animating = true;
            })
            .on_press(|_st: &mut PopupState| {
                emit_dismiss();
            });
    }

    // A freshly started popup compiles the glass shader in the background;
    // until then the content waits, so words never float without their glass.
    // (Headless previews never report shaders ready.)
    let glass_pending =
        !cfg!(feature = "preview") && cx.shader_status(glass_shader()) == ShaderStatus::Pending;
    let (listen, work, reply) = if glass_pending {
        (0.0, 0.0, 0.0)
    } else {
        s.layer_visibility()
    };
    if s.listen_opacity > 0.01 {
        pill = pill.child(listening_content(s, ink, accent, listen));
    }
    if s.work_opacity > 0.01 {
        pill = pill.child(working_content(s, accent, glow_col, work));
        if s.heard_opacity > 0.01 {
            pill = pill.child(heard_content(s, ink, work));
        }
    }
    if s.reply_opacity > 0.01 {
        pill = pill.child(reply_content(s, ink, warning, reply));
        if let Some(thumb) = scroll_thumb(s, reply) {
            pill = pill.child(thumb);
        }
    }

    if s.mode.is_speaking() && !s.text.is_empty() {
        root = root
            .child(reply_measure(s, false))
            .child(reply_measure(s, true));
    }
    if s.mode == Mode::Working && !s.heard.is_empty() {
        root = root.child(heard_measure(s));
    }
    root = root.child(glass_bg).child(pill.dim(s.glass_opacity));

    if let Some(badge) = badge_view(s, pill_x, pill_y) {
        root = root.child(badge);
    }

    // Frames keep coming from `poll`'s wake-ups while anything moves.

    root
}

fn main() {
    #[cfg(feature = "preview")]
    if preview::requested() {
        preview::run();
        return;
    }
    let cli = parse_args();
    // Hyprland's blur rule matches the "reca" namespace; the clear style
    // stays unblurred by using "reca-clear".
    let namespace: &'static str = if cli.surface == "clear" {
        "reca-clear"
    } else {
        "reca"
    };
    let initial_surface = cli.surface.clone();
    let initial_accent = cli.accent.clone();

    rune::run_windows_with(RunOptions { accessory: true }, move |_| {
        let mut app = App::new(AppSpec::new(
            "reca-popup",
            (1.0, 1.0),
            || (),
            |_: &(), _| el(),
        ))
        .windowless();

        let opts = OverlayOptions {
            display: DisplayTarget::Primary,
            keys: KeyPolicy::None,
            input: OverlayInput::Regions,
            prewarm: true,
            ..Default::default()
        };

        let spec = OverlaySpec::new(namespace, (SURFACE_W, SURFACE_H), view)
            .edge(ScreenEdge::Bottom)
            .margin(8.0)
            .align(Align::Center)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
            .options(opts)
            .srgb_blend(true)
            .prewarm_shaders([glass_shader().clone()])
            .poll(poll)
            .on_frame_drawn({
                // RECA_POPUP_FPS=1 prints the frame rate, for tuning.
                let report = std::env::var_os("RECA_POPUP_FPS").is_some();
                let mut frames = 0u32;
                let mut since = std::time::Instant::now();
                move |_| {
                    if !report {
                        return;
                    }
                    frames += 1;
                    if since.elapsed() >= Duration::from_secs(1) {
                        eprintln!("reca-popup: {frames} frames/s");
                        frames = 0;
                        since = std::time::Instant::now();
                    }
                }
            });

        let overlay = app.overlay(
            spec,
            PopupState::new(initial_surface.clone(), &initial_accent),
        );
        let _ = OVERLAY_HANDLE.set(overlay.clone());

        let app_handle = app.handle();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            let mut reader = std::io::BufReader::new(stdin.lock());
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        app_handle.quit();
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Some(msg) = Incoming::parse_line(trimmed) else {
                            continue;
                        };
                        let is_state = matches!(msg, Incoming::State { .. });
                        // Looked up here, off the event thread.
                        let output = match &msg {
                            Incoming::State {
                                monitor: Some(name),
                                ..
                            } => outputs::global_for(name),
                            _ => None,
                        };
                        if matches!(msg, Incoming::Level(_)) {
                            // Levels only feed the waveform's targets; the
                            // paced animation tick draws them, so 25 updates
                            // a second don't each force a frame of their own.
                            overlay.update_if(move |s, tx| {
                                s.apply(msg);
                                tx.wake_after(Duration::from_millis(1));
                                false
                            });
                            continue;
                        }
                        let handle = overlay.clone();
                        // Showing and hiding happen on the event thread, in
                        // order with `poll`'s hide after a fade-out; deciding
                        // here could let a late hide win over a new state.
                        overlay.update(move |s, tx| {
                            s.apply(msg);
                            if let Some(global) = output
                                && s.output != Some(global)
                            {
                                s.output = Some(global);
                                // Already on screen elsewhere (a reply waits
                                // there until clicked): follow the user over.
                                if s.surface_shown == Some(true) {
                                    handle.set_display(DisplayTarget::Native(
                                        NativeDisplayId::Wayland(global),
                                    ));
                                }
                            }
                            if is_state {
                                sync_surface(s, &handle);
                            }
                            if s.needs_continuous_frames() {
                                tx.wake_after(Duration::from_millis(1));
                            }
                        });
                    }
                }
            }
            // Give quit a moment if stdin closed right at startup.
            std::thread::sleep(Duration::from_millis(10));
        });

        vec![WindowSpec::from_app("reca-popup", app)]
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_protocol_messages() {
        let m =
            Incoming::parse_line(r#"{"state":"listening","text":"","handsFree":true}"#).unwrap();
        assert!(matches!(
            m,
            Incoming::State {
                mode: Mode::Listening,
                hands_free: true,
                ..
            }
        ));
        let shown = Incoming::parse_line(r#"{"state":"reply","text":"hi","monitor":"DP-4"}"#);
        assert!(matches!(
            shown,
            Some(Incoming::State { monitor: Some(ref name), .. }) if name == "DP-4"
        ));
        let l = Incoming::parse_line(r#"{"level":0.75}"#).unwrap();
        assert!(matches!(l, Incoming::Level(v) if (v - 0.75).abs() < 0.001));
        let a = Incoming::parse_line(r#"{"activity":"web"}"#).unwrap();
        assert!(matches!(a, Incoming::Activity(ref k) if k == "web"));
        let st = Incoming::parse_line(r##"{"style":"aurora","accent":"#22C55E"}"##).unwrap();
        assert!(matches!(
            st,
            Incoming::Style {
                style: Some(ref s),
                accent: Some(ref c),
            } if s == "aurora" && c == "#22C55E"
        ));
    }

    #[test]
    fn renders_all_modes_headlessly() {
        let mut state = PopupState::new("classic".into(), "#3B82F6");
        state.apply(Incoming::State {
            mode: Mode::Listening,
            text: String::new(),
            hands_free: true,
            partial: false,
            monitor: None,
        });
        state.apply(Incoming::Level(0.65));
        let mut rt = rune::Runtime::new(
            state,
            view,
            (SURFACE_W, SURFACE_H),
            rune::Env::new(true, 1.0),
        );
        let mut t = 0.0;
        for _ in 0..30 {
            t += 1.0 / 60.0;
            rt.update(move |s, _| {
                s.tick(t);
            });
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("waveform"))
        );

        rt.update(|s, _| {
            s.apply(Incoming::State {
                mode: Mode::Working,
                text: String::new(),
                hands_free: false,
                partial: false,
                monitor: None,
            });
            s.apply(Incoming::Activity("web".into()));
        });
        for _ in 0..30 {
            t += 1.0 / 60.0;
            rt.update(move |s, _| {
                s.tick(t);
            });
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("spark"))
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("tool-badge"))
        );

        rt.update(|s, _| {
            s.apply(Incoming::State {
                mode: Mode::Reply,
                text: "Done. Opened Firefox on workspace 2.".into(),
                hands_free: false,
                partial: false,
                monitor: None,
            });
        });
        for _ in 0..30 {
            t += 1.0 / 60.0;
            rt.update(move |s, _| {
                s.tick(t);
            });
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("reply-box"))
        );
    }

    #[test]
    fn glass_shader_compiles_to_spirv() {
        let full = format!(
            "{}\n{}",
            rune_paint::ELEMENT_SHADER_PRELUDE_WGSL,
            GLASS_WGSL
        );
        let spv = rune_wgsl::compile_to_spv(&full, &rune_wgsl::SpvOptions::default())
            .expect("glass.wgsl must compile to valid SPIR-V");
        assert!(!spv.is_empty());
    }
}
