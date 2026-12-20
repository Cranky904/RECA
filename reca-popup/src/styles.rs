//! The 23 frosted-glass surface styles and sRGB color helpers for RECA's popup.

use rune::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RimKind {
    Plain = 0,
    Specular = 1,
    Hairline = 2,
    Holo = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DecorKind {
    None = 0,
    Aurora = 1,
    Grain = 2,
    Starlight = 3,
    Tide = 4,
    Bubble = 5,
    Shimmer = 6,
    Ember = 7,
    Retro = 8,
    Lava = 9,
    Prism = 10,
    Fireflies = 11,
}

impl DecorKind {
    /// Whether this decoration animates continuously over time.
    pub const fn animated(self) -> bool {
        !matches!(self, Self::None | Self::Grain)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StyleSpec {
    pub tint: Option<[f32; 4]>, // None = derived from accent ("midnight")
    pub sheen: Option<[f32; 3]>,
    pub rim: RimKind,
    pub rim_alpha: f32,
    pub shadow: bool,
    pub band: bool,
    pub decor: DecorKind,
}

impl StyleSpec {
    pub fn by_name(name: &str) -> Self {
        match name {
            "smoked" => Self {
                tint: Some([0.02, 0.025, 0.035, 0.82]),
                sheen: Some([0.06, 0.0, 0.0]),
                rim: RimKind::Plain,
                rim_alpha: 0.10,
                shadow: false,
                band: false,
                decor: DecorKind::None,
            },
            "midnight" => Self {
                tint: None,
                sheen: Some([0.10, 0.03, 0.0]),
                rim: RimKind::Plain,
                rim_alpha: 0.20,
                shadow: false,
                band: false,
                decor: DecorKind::None,
            },
            "frost" => Self {
                tint: Some([0.30, 0.32, 0.37, 0.46]),
                sheen: Some([0.18, 0.06, 0.03]),
                rim: RimKind::Plain,
                rim_alpha: 0.24,
                shadow: false,
                band: false,
                decor: DecorKind::None,
            },
            "solid" => Self {
                tint: Some([0.0, 0.0, 0.0, 0.95]),
                sheen: None,
                rim: RimKind::Plain,
                rim_alpha: 0.07,
                shadow: false,
                band: false,
                decor: DecorKind::None,
            },
            "graphite" => Self {
                tint: Some([0.05, 0.05, 0.07, 0.78]),
                sheen: Some([0.22, 0.05, -0.10]),
                rim: RimKind::Plain,
                rim_alpha: 0.16,
                shadow: false,
                band: false,
                decor: DecorKind::None,
            },
            "obsidian" => Self {
                tint: Some([0.015, 0.015, 0.02, 0.88]),
                sheen: None,
                rim: RimKind::Hairline,
                rim_alpha: 0.08,
                shadow: true,
                band: false,
                decor: DecorKind::None,
            },
            "slate" => Self {
                tint: Some([0.11, 0.12, 0.14, 0.74]),
                sheen: Some([0.05, 0.01, 0.0]),
                rim: RimKind::Plain,
                rim_alpha: 0.12,
                shadow: true,
                band: false,
                decor: DecorKind::None,
            },
            "mist" => Self {
                tint: Some([0.17, 0.18, 0.21, 0.62]),
                sheen: Some([0.08, 0.02, 0.0]),
                rim: RimKind::Plain,
                rim_alpha: 0.18,
                shadow: true,
                band: false,
                decor: DecorKind::None,
            },
            "liquid" => Self {
                tint: Some([0.06, 0.07, 0.10, 0.42]),
                sheen: None,
                rim: RimKind::Specular,
                rim_alpha: 0.14,
                shadow: false,
                band: true,
                decor: DecorKind::None,
            },
            "clear" => Self {
                tint: Some([0.04, 0.05, 0.07, 0.30]),
                sheen: None,
                rim: RimKind::Specular,
                rim_alpha: 0.14,
                shadow: false,
                band: true,
                decor: DecorKind::None,
            },
            "aurora" => Self {
                tint: Some([0.03, 0.035, 0.06, 0.74]),
                sheen: Some([0.08, 0.0, -0.12]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Aurora,
            },
            "holo" => Self {
                tint: Some([0.03, 0.035, 0.05, 0.80]),
                sheen: None,
                rim: RimKind::Holo,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::None,
            },
            "grain" => Self {
                tint: Some([0.09, 0.095, 0.11, 0.72]),
                sheen: Some([0.08, 0.0, -0.12]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Grain,
            },
            "starlight" => Self {
                tint: Some([0.025, 0.035, 0.08, 0.82]),
                sheen: Some([0.08, 0.0, -0.12]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Starlight,
            },
            "tide" => Self {
                tint: Some([0.02, 0.04, 0.07, 0.80]),
                sheen: Some([0.08, 0.0, -0.12]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Tide,
            },
            "bubble" => Self {
                tint: Some([0.05, 0.06, 0.08, 0.55]),
                sheen: None,
                rim: RimKind::Specular,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Bubble,
            },
            "shimmer" => Self {
                tint: Some([0.03, 0.035, 0.045, 0.82]),
                sheen: Some([0.08, 0.0, -0.12]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Shimmer,
            },
            "ember" => Self {
                tint: Some([0.05, 0.03, 0.03, 0.80]),
                sheen: Some([0.08, 0.0, -0.12]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Ember,
            },
            "retro" => Self {
                tint: Some([0.015, 0.03, 0.06, 0.88]),
                sheen: None,
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Retro,
            },
            "lava" => Self {
                tint: Some([0.03, 0.03, 0.05, 0.82]),
                sheen: Some([0.08, 0.0, -0.10]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Lava,
            },
            "prism" => Self {
                tint: Some([0.03, 0.035, 0.05, 0.78]),
                sheen: None,
                rim: RimKind::Specular,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Prism,
            },
            "fireflies" => Self {
                tint: Some([0.02, 0.03, 0.035, 0.82]),
                sheen: Some([0.06, 0.0, -0.12]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::Fireflies,
            },
            // "classic" and any unknown style
            _ => Self {
                tint: Some([0.07, 0.08, 0.11, 0.58]),
                sheen: Some([0.13, 0.04, 0.02]),
                rim: RimKind::Plain,
                rim_alpha: 0.14,
                shadow: false,
                band: false,
                decor: DecorKind::None,
            },
        }
    }

    pub fn is_animated(self) -> bool {
        self.decor.animated() || self.rim == RimKind::Holo
    }

    pub fn resolved_tint(self, accent: [f32; 3]) -> [f32; 4] {
        match self.tint {
            Some(rgba) => rgba,
            None => [
                0.02 + accent[0] * 0.14,
                0.03 + accent[1] * 0.14,
                0.04 + accent[2] * 0.16,
                0.70,
            ],
        }
    }

    pub fn sheen_ink(self, accent: [f32; 3]) -> [f32; 3] {
        if self.tint.is_none() {
            lighter_rgb(accent, 1.5)
        } else {
            [1.0, 1.0, 1.0]
        }
    }
}

/// Parses `#rrggbb` into sRGB `[r, g, b]` in `0.0..=1.0`.
pub fn parse_hex_rgb(hex: &str) -> Option<[f32; 3]> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0])
}

/// Converts sRGB floats `[r, g, b]` + alpha to a Rune linear `Color`.
pub fn srgb_color(rgb: [f32; 3], a: f32) -> Color {
    let r = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::srgb_u8(r, g, b).alpha(a.clamp(0.0, 1.0))
}

/// Mixes sRGB `rgb` toward white by `t` (matches `Overlay.qml`'s `light(t)`).
pub fn light_rgb(rgb: [f32; 3], t: f32) -> [f32; 3] {
    [
        rgb[0] + (1.0 - rgb[0]) * t,
        rgb[1] + (1.0 - rgb[1]) * t,
        rgb[2] + (1.0 - rgb[2]) * t,
    ]
}

/// Approximates `Qt.lighter(color, factor)` in sRGB.
pub fn lighter_rgb(rgb: [f32; 3], factor: f32) -> [f32; 3] {
    [
        (rgb[0] * factor).min(1.0),
        (rgb[1] * factor).min(1.0),
        (rgb[2] * factor).min(1.0),
    ]
}

pub fn mix_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}
