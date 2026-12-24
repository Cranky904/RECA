//! Popup view state, voice-activity tracking, rolling loudness bars,
//! badge linger/swap state machine, and smooth animations.

use crate::glyphs;
use crate::markdown::Rich;
use crate::styles::{StyleSpec, parse_hex_rgb};

pub const SURFACE_W: f32 = 600.0;
pub const SURFACE_H: f32 = 320.0;
pub const MAX_TEXT_W: f32 = 440.0;
/// A short reply may go this wide when that saves it a line, so a word or
/// two don't end up on a line of their own.
pub const STRETCH_TEXT_W: f32 = 500.0;
/// Replies taller than this (four lines) keep the usual width.
const STRETCH_MAX_H: f32 = 90.0;
pub const MAX_TEXT_H: f32 = 256.0;
/// The spark's circle.
pub const SPARK_W: f32 = 64.0;
/// What RECA heard is one line at most this wide; the rest fades out.
pub const MAX_HEARD_W: f32 = 400.0;
/// Room to its right.
const HEARD_PAD: f32 = 26.0;
pub const WAVEFORM_BARS: usize = 19;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Hidden,
    Listening,
    Working,
    Reply,
    Error,
}

impl Mode {
    pub fn from_str(s: &str) -> Self {
        match s {
            "listening" => Self::Listening,
            "working" => Self::Working,
            "reply" => Self::Reply,
            "error" => Self::Error,
            _ => Self::Hidden,
        }
    }

    pub fn is_shown(self) -> bool {
        self != Self::Hidden
    }

    pub fn is_speaking(self) -> bool {
        matches!(self, Self::Reply | Self::Error)
    }
}

/// Incoming command parsed from stdin JSON lines.
#[derive(Clone, Debug)]
pub enum Incoming {
    State {
        mode: Mode,
        text: String,
        hands_free: bool,
        /// The reply is still being written.
        partial: bool,
        /// The focused monitor's connector name, for showing up there.
        monitor: Option<String>,
    },
    Level(f32),
    Activity(String),
    Style {
        style: Option<String>,
        accent: Option<String>,
    },
}

impl Incoming {
    pub fn parse_line(line: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let obj = value.as_object()?;
        if let Some(level) = obj.get("level").and_then(|v| v.as_f64()) {
            return Some(Self::Level((level as f32).clamp(0.0, 1.0)));
        }
        if let Some(activity) = obj.get("activity").and_then(|v| v.as_str()) {
            return Some(Self::Activity(activity.to_owned()));
        }
        if obj.contains_key("style") || obj.contains_key("accent") {
            let style = obj.get("style").and_then(|v| v.as_str()).map(str::to_owned);
            let accent = obj
                .get("accent")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            if style.is_some() || accent.is_some() {
                return Some(Self::Style { style, accent });
            }
        }
        if let Some(state) = obj.get("state").and_then(|v| v.as_str()) {
            let text = obj
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned();
            let hands_free = obj
                .get("handsFree")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let partial = obj.get("partial").and_then(|v| v.as_bool()) == Some(true);
            let monitor = obj
                .get("monitor")
                .and_then(|v| v.as_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            return Some(Self::State {
                mode: Mode::from_str(state),
                text,
                hands_free,
                partial,
                monitor,
            });
        }
        None
    }
}

/// Adaptive voice-activity detector (matches `Overlay.qml`'s `voice` item).
#[derive(Clone, Debug)]
pub struct VoiceActivity {
    pub floor: f32,
    pub active: bool,
    pub hold_until: f64,
    pub glow: f32,
}

impl Default for VoiceActivity {
    fn default() -> Self {
        Self {
            floor: 0.35,
            active: false,
            hold_until: 0.0,
            glow: 0.0,
        }
    }
}

impl VoiceActivity {
    pub fn reset(&mut self) {
        self.floor = 0.35;
        self.active = false;
        self.hold_until = 0.0;
    }

    pub fn feed(&mut self, level: f32, now: f64) {
        self.floor = if level < self.floor {
            self.floor * 0.6 + level * 0.4
        } else {
            (self.floor + 0.004).min(level)
        };
        if level > (self.floor + 0.16).max(0.32) {
            self.active = true;
            self.hold_until = now + 0.38;
        }
    }

    pub fn tick(&mut self, listening: bool, now: f64, dt: f32) -> bool {
        if self.active && now >= self.hold_until {
            self.active = false;
        }
        let target = if self.active && listening { 1.0 } else { 0.0 };
        let tau = if self.active { 0.045 } else { 0.18 };
        step_exp(&mut self.glow, target, tau, dt)
    }
}

/// Tool badge linger & cross-fade state machine (matches `Badge.qml`).
#[derive(Clone, Debug, Default)]
pub struct BadgeState {
    pub kind: String,
    pub shown: String,
    pub drawn: String,
    pub linger_until: Option<f64>,
    pub swap_phase: Option<SwapPhase>,
    pub opacity: f32,
    pub scale: f32,
    pub scale_v: f32,
    pub glyph_opacity: f32,
}

#[derive(Clone, Copy, Debug)]
pub enum SwapPhase {
    FadingOut { started: f64 },
    FadingIn { started: f64 },
}

impl BadgeState {
    pub fn set_kind(&mut self, kind: String, working: bool, now: f64) {
        if kind == self.kind {
            return;
        }
        self.kind = kind;
        if !self.kind.is_empty() {
            self.linger_until = None;
            if self.shown.is_empty() || !working {
                self.swap_phase = None;
                self.glyph_opacity = 1.0;
                self.shown = self.kind.clone();
                if !self.shown.is_empty() {
                    self.drawn = self.shown.clone();
                }
            } else if self.kind != self.shown {
                self.swap_phase = Some(SwapPhase::FadingOut { started: now });
            }
        } else {
            self.linger_until = Some(now + 0.45);
        }
    }

    pub fn set_active(&mut self, working: bool) {
        if !working {
            self.linger_until = None;
            self.swap_phase = None;
            self.shown.clear();
        } else if !self.kind.is_empty() {
            self.glyph_opacity = 1.0;
            self.shown = self.kind.clone();
            self.drawn = self.shown.clone();
        }
    }

    pub fn visible_kind(&self, working: bool) -> bool {
        working && !self.shown.is_empty() && glyphs::badge_path(&self.shown).is_some()
    }

    pub fn tick(&mut self, working: bool, now: f64, dt: f32) -> bool {
        let mut moving = false;
        if let Some(until) = self.linger_until {
            if now >= until {
                self.linger_until = None;
                self.shown.clear();
            } else {
                moving = true;
            }
        }
        if let Some(phase) = self.swap_phase {
            moving = true;
            match phase {
                SwapPhase::FadingOut { started } => {
                    let t = ((now - started) / 0.09).clamp(0.0, 1.0) as f32;
                    self.glyph_opacity = 1.0 - t;
                    if t >= 1.0 {
                        if !self.kind.is_empty() {
                            self.shown = self.kind.clone();
                            self.drawn = self.shown.clone();
                        }
                        self.swap_phase = Some(SwapPhase::FadingIn { started: now });
                    }
                }
                SwapPhase::FadingIn { started } => {
                    let t = ((now - started) / 0.14).clamp(0.0, 1.0) as f32;
                    self.glyph_opacity = t;
                    if t >= 1.0 {
                        self.glyph_opacity = 1.0;
                        self.swap_phase = None;
                    }
                }
            }
        }
        let vis = self.visible_kind(working);
        let target_op = if vis { 1.0 } else { 0.0 };
        let target_sc = if vis { 1.0 } else { 0.4 };
        moving |= step_exp(&mut self.opacity, target_op, 0.06, dt);
        moving |= step_spring_with(BOUNCE, &mut self.scale, &mut self.scale_v, target_sc, dt);
        moving
    }
}

pub struct PopupState {
    pub style_name: String,
    pub style: StyleSpec,
    pub accent_rgb: [f32; 3],

    pub mode: Mode,
    pub text: String,
    /// `text` as drawn: a reply's Markdown rendered, an error as it is.
    pub rich: Rich,
    /// The words on show are an error (drawn in the warning colour), kept
    /// while they fade out into another state.
    pub text_is_error: bool,
    pub text_generation: u64,
    /// More of the same reply. It shows once its size is known; until then
    /// the words before it stay as they are.
    more: Option<Rich>,
    /// The reply is still being written.
    partial: bool,
    /// The reply came in pieces: its words stay in place while the bubble
    /// grows around them.
    pub growing: bool,
    /// Counts replies, not their pieces, so scrolling goes on.
    pub reply_generation: u64,
    /// How well the bubble has fitted the reply so far. Words on show don't
    /// fade again when it has to grow for more.
    fitted: f32,
    /// What RECA heard, next to the spark; kept while it fades out.
    pub heard: String,
    /// Counts what was heard, so each is measured.
    pub heard_generation: u64,
    /// How wide that is, once laid out.
    heard_w: f32,
    /// How visible it is; the spark moves over to make room for it.
    pub heard_opacity: f32,
    hearing: bool,
    pub hands_free: bool,
    /// The hands-free edge, eased in and out (0–1).
    pub hands_free_edge: f32,
    pub hovered: bool,
    /// The brighter edge of a hovered reply, eased in and out (0–1).
    pub hover_edge: f32,

    pub level: f32,
    pub smooth_level: f32,
    pub history: [f32; WAVEFORM_BARS],
    pub smooth_bars: [f32; WAVEFORM_BARS],
    pub voice: VoiceActivity,
    pub badge: BadgeState,

    // Measured / estimated reply text box dimensions.
    pub reply_w: f32,
    pub reply_h: f32,
    pub overflowing: bool,
    pub single_line: bool,
    /// The reply's size at the usual width and stretched, once laid out.
    measured: [Option<(f32, f32)>; 2],

    // Animated pill geometry.
    pub pill_w: f32,
    pub pill_h: f32,
    pub pill_r: f32,
    pub glass_opacity: f32,
    pub glass_scale: f32,
    pub glass_scale_v: f32,
    /// The spark's pop-in scale (springs past 1 a little, like the glass).
    pub spark_scale: f32,
    pub spark_scale_v: f32,
    /// Where a long reply is scrolled to, and how far it can go.
    pub scroll_offset: f32,
    pub scroll_max: f32,
    pub listen_opacity: f32,
    pub work_opacity: f32,
    pub reply_opacity: f32,

    /// Whether the layer surface is mapped (tracked on the event thread).
    /// `None` until the first sync with the overlay.
    pub surface_shown: Option<bool>,
    /// The Wayland output (registry-global name) to map on next time.
    pub output: Option<u32>,

    pub now: f64,
    pub last_tick: Option<f64>,
    pub work_started: f64,
    pub animating: bool,
}

impl PopupState {
    pub fn new(style_name: String, accent_hex: &str) -> Self {
        let style = StyleSpec::by_name(&style_name);
        let accent_rgb = parse_hex_rgb(accent_hex).unwrap_or([0.231, 0.510, 0.965]);
        Self {
            style_name,
            style,
            accent_rgb,
            mode: Mode::Hidden,
            text: String::new(),
            rich: Rich::default(),
            text_is_error: false,
            text_generation: 0,
            more: None,
            partial: false,
            growing: false,
            reply_generation: 0,
            fitted: 0.0,
            heard: String::new(),
            heard_generation: 0,
            heard_w: 0.0,
            heard_opacity: 0.0,
            hearing: false,
            hands_free: false,
            hands_free_edge: 0.0,
            hovered: false,
            hover_edge: 0.0,
            level: 0.0,
            smooth_level: 0.0,
            history: [0.0; WAVEFORM_BARS],
            smooth_bars: [0.0; WAVEFORM_BARS],
            voice: VoiceActivity::default(),
            badge: BadgeState {
                scale: 0.4,
                glyph_opacity: 1.0,
                ..Default::default()
            },
            reply_w: 160.0,
            reply_h: 22.0,
            overflowing: false,
            single_line: true,
            measured: [None; 2],
            pill_w: 176.0,
            pill_h: 64.0,
            pill_r: 32.0,
            glass_opacity: 0.0,
            glass_scale: 0.9,
            glass_scale_v: 0.0,
            spark_scale: 0.6,
            spark_scale_v: 0.0,
            scroll_offset: 0.0,
            scroll_max: 0.0,
            listen_opacity: 0.0,
            work_opacity: 0.0,
            reply_opacity: 0.0,
            // Unknown at startup: the first sync maps or unmaps it explicitly.
            surface_shown: None,
            output: None,
            now: 0.0,
            last_tick: None,
            work_started: 0.0,
            animating: false,
        }
    }

    pub fn apply(&mut self, msg: Incoming) -> bool {
        let changed = match msg {
            Incoming::State {
                mode,
                text,
                hands_free,
                partial,
                monitor: _,
            } => {
                let prev_mode = self.mode;
                // Words only change for a new reply; the old ones fade out
                // with the glass or cross-fade into the next state.
                let is_error = mode == Mode::Error;
                let text_changed =
                    mode.is_speaking() && (self.text != text || self.text_is_error != is_error);
                let more = text_changed
                    && prev_mode == Mode::Reply
                    && mode == Mode::Reply
                    && !self.text.is_empty()
                    && text.starts_with(&self.text);
                self.mode = mode;
                self.hearing = mode == Mode::Working && !text.is_empty();
                if self.hearing && self.heard != text {
                    self.heard = text.clone();
                    self.heard_generation = self.heard_generation.wrapping_add(1);
                    self.heard_w = 0.0;
                }
                if more {
                    self.more = Some(Rich::parse(&text));
                    self.growing = true;
                    self.text = text;
                } else if text_changed {
                    self.rich = if is_error {
                        Rich::plain(&text)
                    } else {
                        Rich::parse(&text)
                    };
                    self.more = None;
                    self.growing = false;
                    self.fitted = 0.0;
                    self.reply_generation = self.reply_generation.wrapping_add(1);
                    self.text = text;
                    self.scroll_offset = 0.0;
                    self.scroll_max = 0.0;
                } else if !mode.is_speaking()
                    && let Some(rich) = self.more.take()
                {
                    // It fades out before it was laid out.
                    self.rich = rich;
                }
                if !prev_mode.is_speaking() {
                    self.fitted = 0.0;
                }
                let finished = std::mem::replace(&mut self.partial, partial) && !partial;
                if mode.is_speaking() {
                    self.text_is_error = is_error;
                }
                self.hands_free = hands_free;
                if text_changed {
                    self.text_generation = self.text_generation.wrapping_add(1);
                    self.measured = [None; 2];
                    if !more {
                        self.estimate_reply_box();
                    }
                } else if finished && mode.is_speaking() {
                    self.fit_reply();
                }
                if mode == Mode::Listening && prev_mode != Mode::Listening {
                    self.voice.reset();
                    self.history = [0.0; WAVEFORM_BARS];
                    self.smooth_bars = [0.0; WAVEFORM_BARS];
                }
                if mode == Mode::Working && prev_mode != Mode::Working {
                    self.work_started = self.now;
                    if self.work_opacity < 0.02 {
                        self.spark_scale = 0.6;
                        self.spark_scale_v = 0.0;
                    }
                }
                if !mode.is_speaking() {
                    self.hovered = false;
                }
                self.badge.set_active(mode == Mode::Working);
                // If transitioning from hidden, snap initial pill size to target so it
                // pops in cleanly at the right shape instead of morphing from an old size.
                if prev_mode == Mode::Hidden && mode.is_shown() && self.glass_opacity < 0.02 {
                    let (tw, th, tr) = self.target_pill();
                    self.pill_w = tw;
                    self.pill_h = th;
                    self.pill_r = tr;
                    // What faded out with the glass last time stays gone.
                    self.glass_scale = 0.9;
                    self.glass_scale_v = 0.0;
                    self.listen_opacity = 0.0;
                    self.work_opacity = 0.0;
                    self.reply_opacity = 0.0;
                }
                true
            }
            Incoming::Level(level) => {
                self.level = level;
                if self.mode == Mode::Listening {
                    self.history.rotate_left(1);
                    self.history[WAVEFORM_BARS - 1] = level;
                    self.voice.feed(level, self.now);
                    true
                } else {
                    false
                }
            }
            Incoming::Activity(kind) => {
                self.badge
                    .set_kind(kind, self.mode == Mode::Working, self.now);
                true
            }
            Incoming::Style { style, accent } => {
                let mut updated = false;
                if let Some(name) = style {
                    self.style = StyleSpec::by_name(&name);
                    self.style_name = name;
                    updated = true;
                }
                if let Some(hex) = accent
                    && let Some(rgb) = parse_hex_rgb(&hex)
                {
                    self.accent_rgb = rgb;
                    updated = true;
                }
                updated
            }
        };
        if changed {
            self.animating = true;
        }
        changed
    }

    /// Updates reply box size from Rune's measured layout when available, or
    /// estimates it before the first layout pass.
    pub fn estimate_reply_box(&mut self) {
        if self.text.is_empty() {
            self.reply_w = 120.0;
            self.reply_h = 20.0;
            self.overflowing = false;
            self.single_line = true;
            return;
        }
        // Conservative estimate for Inter Medium 14px (~7.6pt avg char width, 20pt line height).
        let char_w = 7.8_f32;
        let line_h = 20.0_f32;
        let mut max_line_w = 0.0_f32;
        let mut total_lines = 0usize;
        for para in self.rich.text.split('\n') {
            // Joiners inside kaomoji take no room.
            let w = para.chars().filter(|c| *c != '\u{2060}').count() as f32 * char_w;
            max_line_w = max_line_w.max(w);
            let wrapped = ((w / MAX_TEXT_W).ceil() as usize).max(1);
            total_lines += wrapped;
        }
        self.single_line = total_lines <= 1 && max_line_w <= MAX_TEXT_W;
        self.reply_w = max_line_w.clamp(60.0, MAX_TEXT_W);
        let full_h = (total_lines as f32) * line_h;
        self.overflowing = full_h > MAX_TEXT_H + 0.5;
        self.reply_h = full_h.min(MAX_TEXT_H);
    }

    /// Refines the pill dimensions from the reply's actual size, laid out both
    /// at the usual width and `stretched`. Waits until it knows both.
    pub fn sync_measured_reply(&mut self, stretched: bool, w: f32, h: f32) -> bool {
        if !self.mode.is_speaking() || w <= 1.0 || h <= 1.0 {
            return false;
        }
        self.measured[stretched as usize] = Some((w, h));
        self.fit_reply()
    }

    fn fit_reply(&mut self) -> bool {
        let [Some(usual), Some(wide)] = self.measured else {
            return false;
        };
        // Lines are about 20 high; less than half of one is rounding. More
        // words would undo it, so an unfinished reply waits with that.
        let saves_a_line = !self.partial && usual.1 <= STRETCH_MAX_H && wide.1 < usual.1 - 10.0;
        let ((measured_w, measured_h), max_w) = if saves_a_line {
            (wide, STRETCH_TEXT_W)
        } else {
            (usual, MAX_TEXT_W)
        };
        // A hair of slack so the visible copy, laid out at exactly this
        // width, never wraps a line the measurement kept whole.
        let clamped_w = (measured_w + 1.0).clamp(40.0, max_w);
        let overflowing = measured_h > MAX_TEXT_H + 0.5;
        let clamped_h = measured_h.min(MAX_TEXT_H);
        let single_line = measured_h <= 26.0 && measured_w < max_w - 2.0;
        let more = self.more.take();
        let changed = more.is_some()
            || (clamped_w - self.reply_w).abs() > 1.0
            || (clamped_h - self.reply_h).abs() > 1.0
            || overflowing != self.overflowing
            || single_line != self.single_line;
        if let Some(rich) = more {
            self.rich = rich;
        }
        if changed {
            self.reply_w = clamped_w;
            self.reply_h = clamped_h;
            self.overflowing = overflowing;
            self.single_line = single_line;
            self.animating = true;
        }
        changed
    }

    /// Whether what RECA heard is on show and its size is known.
    fn shows_heard(&self) -> bool {
        self.hearing && self.heard_w > 0.0
    }

    pub fn sync_measured_heard(&mut self, w: f32) {
        // A hair of slack, so that the last letter isn't faded out.
        let w = (w + 1.0).min(MAX_HEARD_W);
        if w > 1.0 && (w - self.heard_w).abs() > 0.5 {
            self.heard_w = w;
            self.animating = true;
        }
    }

    pub fn heard_width(&self) -> f32 {
        self.heard_w
    }

    /// Where the spark's circle starts in the pill: in its middle, or at its
    /// left end next to what RECA heard.
    pub fn spark_x(&self) -> f32 {
        ((self.pill_w - SPARK_W) * 0.5 * (1.0 - self.heard_opacity)).max(0.0)
    }

    pub fn target_pill(&self) -> (f32, f32, f32) {
        if self.mode.is_speaking() {
            let w = (self.reply_w + 40.0).clamp(80.0, SURFACE_W - 48.0);
            let h = (self.reply_h + 28.0).clamp(48.0, SURFACE_H - 36.0);
            let cap = if self.overflowing { 32.0 } else { 54.0 };
            let r = (h * 0.5).min(cap);
            (w, h, r)
        } else if self.shows_heard() {
            (SPARK_W + self.heard_w + HEARD_PAD, 64.0, 32.0)
        } else if self.mode == Mode::Working {
            (SPARK_W, 64.0, 32.0)
        } else {
            (176.0, 64.0, 32.0)
        }
    }

    /// How well the pill already fits the current mode's content (0–1).
    /// Content that needs the room (the waveform, reply text) waits for the
    /// pill to grow most of the way before it fades in, instead of showing
    /// up clipped while the shape morphs.
    pub fn content_fit(&self) -> f32 {
        if !self.mode.is_shown() {
            return 1.0;
        }
        let (tw, th, _) = self.target_pill();
        let short = (tw - self.pill_w).max(th - self.pill_h).max(0.0);
        let k = (1.0 - short / 32.0).clamp(0.0, 1.0);
        let fit = k * k * (3.0 - 2.0 * k);
        if self.growing {
            fit.max(self.fitted)
        } else {
            fit
        }
    }

    /// The reply to lay out for its size: with what isn't on show yet.
    pub fn to_measure(&self) -> &Rich {
        self.more.as_ref().unwrap_or(&self.rich)
    }

    /// How visible the listening, working and reply layers are right now.
    /// The layer of the current mode waits for the outgoing one to fade
    /// (and for the pill to make room) so two never sit on top of each other.
    pub fn layer_visibility(&self) -> (f32, f32, f32) {
        let fit = self.content_fit();
        let listen = self.listen_opacity;
        let work = self.work_opacity;
        let reply = self.reply_opacity;
        // The incoming layer starts once the outgoing one is mostly gone.
        let after = |outgoing: f32| {
            let k = (1.0 - outgoing / 0.4).clamp(0.0, 1.0);
            k * k
        };
        match self.mode {
            Mode::Listening => (listen * fit * after(work.max(reply)), work, reply),
            Mode::Working => (listen, work * after(listen.max(reply)), reply),
            Mode::Reply | Mode::Error => (listen, work, reply * fit * after(listen.max(work))),
            Mode::Hidden => (listen, work, reply),
        }
    }

    pub fn is_visually_visible(&self) -> bool {
        self.mode.is_shown() || self.glass_opacity > 0.01
    }

    /// Advances all smooth animations. Returns `true` while another frame is needed.
    pub fn tick(&mut self, now: f64) -> bool {
        let dt = match self.last_tick {
            Some(prev) => ((now - prev) as f32).clamp(0.0, 0.05),
            None => 1.0 / 60.0,
        };
        self.now = now;
        self.last_tick = Some(now);

        let mut moving = false;
        // A hiding popup keeps its shape while it fades out.
        if self.mode.is_shown() {
            let (tw, th, tr) = self.target_pill();
            moving |= step_exp(&mut self.pill_w, tw, 0.09, dt);
            moving |= step_exp(&mut self.pill_h, th, 0.09, dt);
            moving |= step_exp(&mut self.pill_r, tr, 0.09, dt);
        }
        if self.mode.is_speaking() {
            self.fitted = self.fitted.max(self.content_fit());
            // The bubble may not catch up before the reply is complete.
            if self.growing {
                moving |= step_exp(&mut self.fitted, 1.0, 0.075, dt);
            }
        }

        let shown = self.mode.is_shown();
        moving |= step_exp(
            &mut self.glass_opacity,
            if shown { 1.0 } else { 0.0 },
            0.055,
            dt,
        );
        // Pops up from the bottom edge with a little overshoot.
        moving |= step_spring(
            &mut self.glass_scale,
            &mut self.glass_scale_v,
            if shown { 1.0 } else { 0.9 },
            dt,
        );
        moving |= step_spring(
            &mut self.spark_scale,
            &mut self.spark_scale_v,
            if self.mode == Mode::Working { 1.0 } else { 0.6 },
            dt,
        );

        // Hiding fades the content out together with the glass.
        if shown {
            moving |= step_exp(
                &mut self.listen_opacity,
                if self.mode == Mode::Listening {
                    1.0
                } else {
                    0.0
                },
                if self.mode == Mode::Listening {
                    0.07
                } else {
                    0.03
                },
                dt,
            );
            moving |= step_exp(
                &mut self.work_opacity,
                if self.mode == Mode::Working { 1.0 } else { 0.0 },
                if self.mode == Mode::Working {
                    0.08
                } else {
                    0.04
                },
                dt,
            );
            moving |= step_exp(
                &mut self.reply_opacity,
                if self.mode.is_speaking() { 1.0 } else { 0.0 },
                if self.mode.is_speaking() { 0.075 } else { 0.03 },
                dt,
            );
        }

        // The pill closes over the words when they go.
        let heard = if self.shows_heard() { 1.0 } else { 0.0 };
        moving |= step_exp(&mut self.heard_opacity, heard, 0.09, dt);
        moving |= step_exp(&mut self.smooth_level, self.level, 0.035, dt);
        for i in 0..WAVEFORM_BARS {
            moving |= step_exp(&mut self.smooth_bars[i], self.history[i], 0.03, dt);
        }

        moving |= step_exp(
            &mut self.hands_free_edge,
            if self.hands_free && self.mode == Mode::Listening {
                1.0
            } else {
                0.0
            },
            0.08,
            dt,
        );
        moving |= step_exp(
            &mut self.hover_edge,
            if self.hovered && self.mode.is_speaking() {
                1.0
            } else {
                0.0
            },
            0.05,
            dt,
        );
        moving |= self.voice.tick(self.mode == Mode::Listening, now, dt);
        moving |= self.badge.tick(self.mode == Mode::Working, now, dt);

        self.animating = moving;
        moving || self.needs_continuous_frames()
    }

    pub fn needs_continuous_frames(&self) -> bool {
        if !self.is_visually_visible() {
            return false;
        }
        self.mode == Mode::Working || self.work_opacity > 0.01 || self.style.is_animated()
    }

    /// Computes RECA's spark animation parameters at `now`:
    /// `(big_scale, big_angle_rad, small_scale, small_opacity, glow_opacity)`.
    pub fn spark_frame(&self) -> (f32, f32, f32, f32, f32) {
        let elapsed = (self.now - self.work_started).max(0.0) as f32;

        // Large star cycle: 520ms grow/turn, 120ms pause, 760ms return (total 1.40s).
        let big_t = elapsed % 1.40;
        let (big_scale, big_deg, glow_op) = if big_t < 0.52 {
            let u = big_t / 0.52;
            let s = 0.82 + (1.04 - 0.82) * ease_out_back(u, 2.2);
            let deg = 9.0 * ease_out_cubic(u);
            let g = 0.45 + (1.0 - 0.45) * ease_out_quad((big_t / 0.42).min(1.0));
            (s, deg, g)
        } else if big_t < 0.64 {
            (1.04, 9.0, 1.0)
        } else {
            let u = (big_t - 0.64) / 0.76;
            let k = ease_in_out_sine(u);
            (
                1.04 + (0.82 - 1.04) * k,
                9.0 * (1.0 - k),
                1.0 + (0.45 - 1.0) * k,
            )
        };

        // Small star cycle: 380ms pause, 200ms pop, 180ms settle, 260ms pause, 380ms fade, 20ms pause (1.42s).
        let sm_t = elapsed % 1.42;
        let (small_scale, small_op) = if sm_t < 0.38 {
            (0.45, 0.30)
        } else if sm_t < 0.58 {
            let u = (sm_t - 0.38) / 0.20;
            let op_u = ((sm_t - 0.38) / 0.16).min(1.0);
            (
                0.45 + (1.20 - 0.45) * ease_out_quad(u),
                0.30 + (1.0 - 0.30) * op_u,
            )
        } else if sm_t < 0.76 {
            let u = (sm_t - 0.58) / 0.18;
            (1.20 + (0.95 - 1.20) * ease_in_out_quad(u), 1.0)
        } else if sm_t < 1.02 {
            (0.95, 1.0)
        } else if sm_t < 1.40 {
            let u = (sm_t - 1.02) / 0.38;
            let k = u * u;
            (0.95 + (0.45 - 0.95) * k, 1.0 + (0.30 - 1.0) * k)
        } else {
            (0.45, 0.30)
        };

        (
            big_scale,
            big_deg.to_radians(),
            small_scale,
            small_op,
            glow_op,
        )
    }
}

fn step_exp(value: &mut f32, target: f32, tau: f32, dt: f32) -> bool {
    let diff = target - *value;
    if diff.abs() < 0.002 {
        *value = target;
        false
    } else {
        let factor = 1.0 - (-dt / tau.max(0.001)).exp();
        *value += diff * factor;
        true
    }
}

/// The glass and spark: about 0.3 s to settle with ~6% overshoot.
const POP: Spring = Spring {
    omega: 22.0,
    zeta: 0.66,
};
/// The tool badge: a bouncier pop, like the Qt popup's OutBack.
const BOUNCE: Spring = Spring {
    omega: 26.0,
    zeta: 0.45,
};

#[derive(Clone, Copy)]
struct Spring {
    omega: f32,
    zeta: f32,
}

/// Steps an underdamped spring in small slices so long frames stay stable.
fn step_spring(value: &mut f32, velocity: &mut f32, target: f32, dt: f32) -> bool {
    step_spring_with(POP, value, velocity, target, dt)
}

fn step_spring_with(
    spring: Spring,
    value: &mut f32,
    velocity: &mut f32,
    target: f32,
    dt: f32,
) -> bool {
    let Spring { omega, zeta } = spring;
    if (target - *value).abs() < 0.0005 && velocity.abs() < 0.005 {
        *value = target;
        *velocity = 0.0;
        return false;
    }
    let steps = (dt / (1.0 / 240.0)).ceil().max(1.0);
    let h = dt / steps;
    for _ in 0..steps as usize {
        let accel = omega * omega * (target - *value) - 2.0 * zeta * omega * *velocity;
        *velocity += accel * h;
        *value += *velocity * h;
    }
    true
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn ease_out_quad(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u
}

fn ease_in_out_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        2.0 * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(2) * 0.5
    }
}

fn ease_in_out_sine(t: f32) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * t.clamp(0.0, 1.0)).cos()
}

fn ease_out_back(t: f32, overshoot: f32) -> f32 {
    let u = t.clamp(0.0, 1.0) - 1.0;
    1.0 + (overshoot + 1.0) * u * u * u + overshoot * u * u
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(mode: Mode, text: &str) -> Incoming {
        Incoming::State {
            mode,
            text: text.into(),
            hands_free: false,
            partial: false,
            monitor: None,
        }
    }

    /// Ticks at 60 Hz for `seconds`, starting after `from`.
    fn run(s: &mut PopupState, from: f64, seconds: f64) -> f64 {
        let mut t = from;
        while t < from + seconds {
            t += 1.0 / 60.0;
            s.tick(t);
        }
        t
    }

    #[test]
    fn a_hiding_reply_keeps_its_words_shape_and_colour() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Error, "No microphone"));
        let t = run(&mut s, 0.0, 1.0);
        let (w, h) = (s.pill_w, s.pill_h);
        s.apply(state(Mode::Hidden, ""));
        run(&mut s, t, 0.05);
        assert_eq!(s.text, "No microphone");
        assert!(s.text_is_error);
        assert_eq!((s.pill_w, s.pill_h), (w, h));
        assert!(s.glass_opacity > 0.0 && s.glass_opacity < 1.0);
        // The next state cross-fades out of the old words, still red.
        s.apply(state(Mode::Listening, ""));
        assert_eq!(s.text, "No microphone");
        assert!(s.text_is_error);
    }

    #[test]
    fn replies_render_markdown_and_errors_dont() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Reply, "**Hi** there"));
        assert_eq!(s.rich.text, "Hi there");
        s.apply(state(Mode::Error, "**Hi** there"));
        assert_eq!(s.rich.text, "**Hi** there");
    }

    #[test]
    fn the_incoming_layer_waits_for_the_outgoing_one() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Listening, ""));
        let t = run(&mut s, 0.0, 1.0);
        s.apply(state(Mode::Working, ""));
        let t = run(&mut s, t, 1.0 / 60.0);
        let (listen, work, _) = s.layer_visibility();
        assert!(listen > 0.4, "the waveform is still fading out");
        assert!(work < 0.05, "the spark waits for it");
        run(&mut s, t, 0.6);
        let (listen, work, _) = s.layer_visibility();
        assert!(listen < 0.01 && work > 0.99);
    }

    #[test]
    fn reply_text_waits_for_the_bubble_to_grow() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Working, ""));
        let t = run(&mut s, 0.0, 1.0);
        s.apply(state(
            Mode::Reply,
            "A reply long enough to need a much wider bubble.",
        ));
        run(&mut s, t, 1.0 / 60.0);
        assert!(s.content_fit() < 0.1);
        assert!(s.layer_visibility().2 < 0.05);
    }

    #[test]
    fn a_short_reply_stretches_only_to_save_a_line() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        let mut measure = |text: &str, usual: (f32, f32), wide: (f32, f32)| {
            s.apply(state(Mode::Reply, text));
            assert!(!s.sync_measured_reply(false, usual.0, usual.1));
            s.sync_measured_reply(true, wide.0, wide.1);
            (s.reply_w, s.reply_h, s.single_line)
        };
        // A few characters too long: one wider line instead of two.
        let long = measure("a", (430.0, 40.0), (470.0, 20.0));
        assert_eq!(long, (471.0, 20.0, true));
        // No line saved, or a long reply: the usual width.
        let two_lines = measure("b", (438.0, 40.0), (495.0, 40.0));
        assert_eq!(two_lines, (439.0, 40.0, false));
        let tall = measure("c", (438.0, 200.0), (495.0, 180.0));
        assert_eq!(tall, (439.0, 200.0, false));
        // The widest bubble and its halo fit the surface.
        assert!(STRETCH_TEXT_W + 40.0 <= SURFACE_W - 48.0);
    }

    /// A reply that comes in pieces: the bubble grows, and the words in it
    /// neither fade nor move nor wrap differently meanwhile.
    #[test]
    fn a_growing_reply_keeps_its_words_on_show() {
        let piece = |text: &str, partial| Incoming::State {
            mode: Mode::Reply,
            text: text.into(),
            hands_free: false,
            partial,
            monitor: None,
        };
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Working, ""));
        let t = run(&mut s, 0.0, 1.0);
        s.apply(piece("It's sunny", true));
        assert!(!s.growing && s.layer_visibility().2 < 0.05);
        s.sync_measured_reply(false, 70.0, 20.0);
        s.sync_measured_reply(true, 70.0, 20.0);
        let t = run(&mut s, t, 0.6);
        assert!(s.layer_visibility().2 > 0.99);
        let generation = s.reply_generation;

        s.apply(piece("It's sunny in Győr and quite warm", true));
        assert!(s.growing);
        // The old words stay until the new ones have a size.
        assert_eq!(s.rich.text, "It's sunny");
        assert_eq!(s.to_measure().text, "It's sunny in Győr and quite warm");
        assert_eq!(s.reply_w, 71.0);
        s.sync_measured_reply(false, 240.0, 20.0);
        assert_eq!(s.rich.text, "It's sunny");
        assert!(s.sync_measured_reply(true, 240.0, 20.0));
        assert_eq!(s.rich.text, "It's sunny in Győr and quite warm");
        assert_eq!(s.reply_w, 241.0);
        let t = run(&mut s, t, 1.0 / 60.0);
        assert!(s.pill_w < 200.0 && s.layer_visibility().2 > 0.99);
        assert_eq!(s.reply_generation, generation);

        // A wider bubble to save a line has to wait for the last word.
        s.apply(piece("It's sunny in Győr and quite warm for a day", true));
        s.sync_measured_reply(false, 430.0, 40.0);
        s.sync_measured_reply(true, 470.0, 20.0);
        assert_eq!((s.reply_w, s.reply_h), (431.0, 40.0));
        s.apply(piece("It's sunny in Győr and quite warm for a day", false));
        assert_eq!((s.reply_w, s.reply_h), (471.0, 20.0));

        // Hidden before it was laid out, it fades with all its words; the
        // next reply starts over.
        s.apply(piece(
            "It's sunny in Győr and quite warm for a day in May",
            true,
        ));
        s.apply(state(Mode::Working, ""));
        assert!(s.rich.text.ends_with("in May"));
        run(&mut s, t, 1.0);
        s.apply(piece("Next", true));
        assert!(!s.growing && s.layer_visibility().2 < 0.05);
        assert_eq!(s.reply_generation, generation + 1);
    }

    #[test]
    fn what_was_heard_makes_room_next_to_the_spark() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Working, ""));
        let t = run(&mut s, 0.0, 1.0);
        assert_eq!((s.pill_w, s.spark_x()), (64.0, 0.0));
        s.apply(state(Mode::Working, "Next song."));
        // Nothing moves before its size is known.
        assert_eq!(s.target_pill().0, 64.0);
        s.sync_measured_heard(80.0);
        let t = run(&mut s, t, 1.0);
        assert_eq!(s.pill_w, SPARK_W + 81.0 + HEARD_PAD);
        assert!(s.heard_opacity == 1.0 && s.spark_x() == 0.0);
        // It never hides the reply's words.
        assert!(s.text.is_empty());
        // After a while there's only the spark again, in the middle.
        s.apply(state(Mode::Working, ""));
        let t = run(&mut s, t, 0.1);
        assert_eq!(s.heard, "Next song.");
        let middle = s.spark_x() + SPARK_W * 0.5;
        assert!(middle > 32.0 && middle < s.pill_w * 0.5 + 0.1);
        let t = run(&mut s, t, 1.0);
        assert_eq!((s.pill_w, s.heard_opacity), (64.0, 0.0));
        // Long requests are cut.
        s.apply(state(Mode::Working, "A long story"));
        s.sync_measured_heard(3000.0);
        assert!(s.target_pill().0 <= SURFACE_W - 48.0);
        s.apply(state(Mode::Reply, "Hi"));
        run(&mut s, t, 1.0);
        assert_eq!((s.rich.text.as_str(), s.heard_opacity), ("Hi", 0.0));
    }

    #[test]
    fn springs_overshoot_a_little_and_settle() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Reply, "Hi"));
        let mut peak = 0.0f32;
        let mut t = 0.0;
        for _ in 0..60 {
            t += 1.0 / 60.0;
            s.tick(t);
            peak = peak.max(s.glass_scale);
        }
        // ~5% of the 0.9 → 1.0 travel.
        assert!(peak > 1.002 && peak < 1.02, "peak {peak}");
        assert!((s.glass_scale - 1.0).abs() < 0.002);
        assert_eq!(s.glass_scale_v, 0.0);
    }

    #[test]
    fn hidden_and_settled_means_no_more_frames() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        s.apply(state(Mode::Reply, "Hi"));
        let t = run(&mut s, 0.0, 1.0);
        s.apply(state(Mode::Hidden, ""));
        let t = run(&mut s, t, 1.5);
        assert!(!s.is_visually_visible());
        assert!(!s.tick(t + 1.0 / 60.0));
    }

    #[test]
    fn live_style_and_accent_updates_apply_in_place() {
        let mut s = PopupState::new("classic".into(), "#3B82F6");
        assert_eq!(s.surface_shown, None);
        assert!(!s.style.is_animated());

        s.apply(state(Mode::Reply, "Hi"));
        assert!(s.apply(Incoming::Style {
            style: Some("aurora".into()),
            accent: Some("#22C55E".into()),
        }));
        assert_eq!(s.style_name, "aurora");
        assert!(s.style.is_animated());
        assert!(s.needs_continuous_frames());
        let expected = parse_hex_rgb("#22C55E").unwrap();
        assert_eq!(s.accent_rgb, expected);
    }
}
