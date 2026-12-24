//! Offscreen previews of the popup for development, rendered by Rune's
//! headless tooling instead of a layer-shell overlay, e.g.
//!
//! ```sh
//! cargo build --release -p reca-popup --features preview --target-dir target/preview
//! RECA_POPUP_PREVIEW=1 RECA_PREVIEW_STYLE=liquid target/preview/release/reca-popup \
//!     --scene reply --settle --at 1.5 --snap reply.png
//! ```
//!
//! The backdrop stands in for the blurred desktop behind the glass.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rune::{App, AppSpec, Cx, El, Tx, el};

use crate::state::{Incoming, Mode, PopupState, SURFACE_H, SURFACE_W};
use crate::styles::srgb_color;

pub fn requested() -> bool {
    std::env::var_os("RECA_POPUP_PREVIEW").is_some()
}

fn init() -> PopupState {
    let style = std::env::var("RECA_PREVIEW_STYLE").unwrap_or_else(|_| "classic".into());
    let accent = std::env::var("RECA_PREVIEW_ACCENT").unwrap_or_else(|_| "#3B82F6".into());
    PopupState::new(style, &accent)
}

fn show(s: &mut PopupState, mode: Mode, text: &str, hands_free: bool) {
    s.apply(Incoming::State {
        mode,
        text: text.into(),
        hands_free,
        partial: false,
        monitor: None,
    });
}

fn speak(s: &mut PopupState) {
    for i in 0..40 {
        let level = 0.35 + 0.5 * ((i as f32 * 0.9).sin() * 0.5 + 0.5);
        s.apply(Incoming::Level(level));
    }
}

const LONG_REPLY: &str = "Here is a longer answer that wraps over several lines so the bubble \
    has to grow. It keeps going for a while to show how the pill turns into a rounded card, \
    how the text is laid out, and whether the edge fade appears once the reply no longer fits \
    in the bubble. A few more words make sure it overflows: the quick brown fox jumps over the \
    lazy dog, again and again, until the scroll fade shows at the bottom edge of the card.";

type Scene = (&'static str, fn(&mut PopupState));

const SCENES: &[Scene] = &[
    ("listening", |s| {
        show(s, Mode::Listening, "", false);
        speak(s);
    }),
    ("hands-free", |s| {
        show(s, Mode::Listening, "", true);
        speak(s);
    }),
    ("working", |s| show(s, Mode::Working, "", false)),
    ("working-badge", |s| {
        show(s, Mode::Working, "", false);
        let badge = std::env::var("RECA_PREVIEW_BADGE").unwrap_or_else(|_| "web".into());
        s.apply(Incoming::Activity(badge));
    }),
    ("working-heard", |s| {
        show(s, Mode::Working, "Move Firefox to workspace 3.", false);
        s.apply(Incoming::Activity("window".into()));
    }),
    ("working-heard-long", |s| {
        let heard = "Okay, so I have been thinking about the website, and there are a few things";
        show(s, Mode::Working, heard, false)
    }),
    // From listening to the reply, as a spoken request goes.
    ("request", |s| {
        show(s, Mode::Listening, "", false);
        speak(s);
        REQUEST.store(true, Ordering::Relaxed);
    }),
    ("reply", |s| {
        show(
            s,
            Mode::Reply,
            "Done. Opened Firefox on workspace 2.",
            false,
        )
    }),
    ("reply-short", |s| show(s, Mode::Reply, "Sure!", false)),
    ("reply-two-lines", |s| {
        show(
            s,
            Mode::Reply,
            "Your next meeting is the design review at 15:30, and the build on main passed \
             a few minutes ago.",
            false,
        )
    }),
    ("reply-stretch", |s| {
        show(
            s,
            Mode::Reply,
            "Not much, just sitting here ready to help. What about you? (・ω・)",
            false,
        )
    }),
    ("reply-kaomoji", |s| {
        show(
            s,
            Mode::Reply,
            "Not much, just sitting here ready to help out. What about you?? (・ω・) \
             I could tidy your downloads if you want, there's a lot in there. ヽ(◕ω◕)ﾉ",
            false,
        )
    }),
    ("reply-long", |s| show(s, Mode::Reply, LONG_REPLY, false)),
    ("reply-overflow", |s| {
        let text = format!("{LONG_REPLY}\n\n{LONG_REPLY}");
        show(s, Mode::Reply, &text, false)
    }),
    ("reply-emoji", |s| {
        show(
            s,
            Mode::Reply,
            "Playing lofi beats 🎵 — enjoy! ✨ ★ → ✓ ½ °C ąčęėįšųū 日本語",
            false,
        )
    }),
    ("reply-wide", |s| {
        show(s, Mode::Reply, "WOW, MAXIMUM WARMTH MODE ON (◕ω◕)", false)
    }),
    ("reply-narrow", |s| {
        show(s, Mode::Reply, "fill it in, it's still all lit", false)
    }),
    ("reply-lines", |s| {
        show(
            s,
            Mode::Reply,
            "Three things:\n1. Milk\n2. Eggs\n3. Bread",
            false,
        )
    }),
    ("reply-markdown", |s| {
        show(
            s,
            Mode::Reply,
            "**Done.** Moved *three* files to `~/Pictures` and ~~two~~ one to the trash:\n\
             - `cat.png`, the **big** one\n  - a nested note\n- [x] checked\n\
             1. First\n2. Second\n\n```sh\nls -l ~/Pictures\ndu -sh .\n```",
            false,
        )
    }),
    ("reply-code", |s| {
        show(
            s,
            Mode::Reply,
            "Run `reca triggers` to **list** them.",
            false,
        )
    }),
    ("error", |s| {
        show(s, Mode::Error, "Microphone: no default microphone", false)
    }),
    // Plays `TOUR` over time; render it with `--frames`/`--video` to check transitions.
    ("tour", |_| TOUR.store(true, Ordering::Relaxed)),
    // A reply that shows while it's being written.
    ("reply-growing", |s| {
        show(s, Mode::Working, "", false);
        GROWING.store(true, Ordering::Relaxed);
    }),
];

static REQUEST: AtomicBool = AtomicBool::new(false);

const REQUEST_SCRIPT: &[(f64, fn(&mut PopupState))] = &[
    (0.4, |s| show(s, Mode::Working, "", false)),
    (0.42, |s| {
        show(s, Mode::Working, "How's the weather tomorrow?", false)
    }),
    (1.2, |s| {
        s.apply(Incoming::Activity("web".into()));
    }),
    (2.2, |s| show(s, Mode::Working, "", false)),
    (2.8, |s| show(s, Mode::Reply, "Sunny, up to 12 °C.", false)),
];

static GROWING: AtomicBool = AtomicBool::new(false);
const GROWING_REPLY: &str = "Tomorrow will be **sunny** with up to 12 °C, but it rains from \
    six in the evening on. Take an umbrella if you go to the concert.";

/// The words written by `now`, a few every 60 ms from half a second on.
fn grow(s: &mut PopupState, now: f64) {
    let words: Vec<&str> = GROWING_REPLY.split(' ').collect();
    let written = ((now - 0.5).max(0.0) / 0.06) as usize;
    if written > 0 && (s.text != GROWING_REPLY || s.mode != Mode::Reply) {
        s.apply(Incoming::State {
            mode: Mode::Reply,
            text: words[..written.min(words.len())].join(" "),
            hands_free: false,
            partial: written <= words.len(),
            monitor: None,
        });
    }
}

static TOUR: AtomicBool = AtomicBool::new(false);
static TOUR_STEP: AtomicUsize = AtomicUsize::new(0);

/// `(seconds, step)`: the popup's states in the order a request goes through them.
const TOUR_SCRIPT: &[(f64, fn(&mut PopupState))] = &[
    (0.1, |s| show(s, Mode::Listening, "", false)),
    (1.2, |s| show(s, Mode::Working, "", false)),
    (1.6, |s| {
        s.apply(Incoming::Activity("shell".into()));
    }),
    (2.3, |s| {
        s.apply(Incoming::Activity("web".into()));
    }),
    (2.9, |s| {
        s.apply(Incoming::Activity(String::new()));
    }),
    (3.1, |s| {
        show(
            s,
            Mode::Reply,
            "Done. Opened Firefox on workspace 2.",
            false,
        )
    }),
    (4.4, |s| show(s, Mode::Hidden, "", false)),
    (5.0, |s| {
        show(s, Mode::Error, "Microphone: no default microphone", false)
    }),
    (5.8, |s| show(s, Mode::Listening, "", true)),
    (6.8, |s| show(s, Mode::Working, "", false)),
    (7.4, |s| show(s, Mode::Reply, LONG_REPLY, false)),
    (8.8, |s| show(s, Mode::Hidden, "", false)),
];

fn poll(s: &mut PopupState, now: f64, tx: &mut Tx) -> bool {
    if GROWING.load(Ordering::Relaxed) {
        grow(s, now);
    }
    let script = if REQUEST.load(Ordering::Relaxed) {
        REQUEST_SCRIPT
    } else {
        TOUR_SCRIPT
    };
    if TOUR.load(Ordering::Relaxed) || REQUEST.load(Ordering::Relaxed) {
        let mut step = TOUR_STEP.load(Ordering::Relaxed);
        while let Some((at, apply)) = script.get(step)
            && now >= *at
        {
            apply(s);
            step += 1;
        }
        TOUR_STEP.store(step, Ordering::Relaxed);
        if s.mode == Mode::Listening {
            let level = 0.35 + 0.5 * ((now as f32 * 13.0).sin() * 0.5 + 0.5);
            s.apply(Incoming::Level(level));
        }
    }
    crate::poll(s, now, tx)
}

fn view(s: &PopupState, cx: &mut Cx<PopupState>) -> El {
    el().key("preview-backdrop")
        .w_full()
        .h_full()
        .linear_gradient(
            2.2,
            [
                (0.0, srgb_color([0.16, 0.20, 0.32], 1.0)),
                (0.5, srgb_color([0.30, 0.22, 0.38], 1.0)),
                (1.0, srgb_color([0.10, 0.28, 0.30], 1.0)),
            ],
        )
        .child(crate::view(s, cx))
}

pub fn run() {
    App::new(AppSpec {
        scenes: SCENES,
        poll: Some(poll),
        ..AppSpec::new("reca-popup-preview", (SURFACE_W, SURFACE_H), init, view)
    })
    .run();
}
