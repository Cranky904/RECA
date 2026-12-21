//! Tool badge SVG paths (24×24) and RECA's spark star paths (512×512).

use rune::{Color, LineCap, Shape};

/// 24-unit SVG path data for each tool activity badge (matches `agent.rs::tool_icon`).
pub fn badge_path(kind: &str) -> Option<(&'static str, bool)> {
    let (path, filled) = match kind {
        "web" => (
            "M3 12 A9 9 0 1 0 21 12 A9 9 0 1 0 3 12 M12 3 A4.5 9 0 0 0 12 21 A4.5 9 0 0 0 12 3 M3 12 L21 12",
            false,
        ),
        "shell" => ("M5 7 L10 12 L5 17 M13 17 L19 17", false),
        "file" => ("M7 3 L14 3 L19 8 L19 21 L7 21 Z M14 3 L14 8 L19 8", false),
        "edit" => (
            "M4 20 L4.6 16 L16 4.6 L19.4 8 L8 19.4 Z M13.6 7 L17 10.4",
            false,
        ),
        "search" => (
            "M10.5 4 A6.5 6.5 0 1 0 10.5 17 A6.5 6.5 0 1 0 10.5 4 M15.5 15.5 L20 20",
            false,
        ),
        "agent" => (
            "M10 6 Q11 13 18 14 Q11 15 10 22 Q9 15 2 14 Q9 13 10 6 Z M18.5 2 Q19 5 22 5.5 Q19 6 18.5 9 Q18 6 15 5.5 Q18 5 18.5 2 Z",
            true,
        ),
        "screen" => (
            "M4 9 L4 5 L8 5 M16 5 L20 5 L20 9 M20 15 L20 19 L16 19 M8 19 L4 19 L4 15 M12 9.5 A2.5 2.5 0 1 0 12 14.5 A2.5 2.5 0 1 0 12 9.5",
            false,
        ),
        "pointer" => (
            "M6 3 L6 19 L10.5 14.8 L13.4 21 L15.8 19.9 L12.9 13.8 L19 13.6 Z",
            false,
        ),
        "panel" => ("M3.5 5 L20.5 5 L20.5 19 L3.5 19 Z M3.5 9 L20.5 9", false),
        "window" => (
            "M3 9 L15 9 L15 20 L3 20 Z M8 9 L8 4 L21 4 L21 15 L15 15",
            false,
        ),
        "music" => (
            "M9 18 L9 5.5 L19 3.5 L19 16 M9 18 A2.8 2.8 0 1 1 3.4 18 A2.8 2.8 0 1 1 9 18 M19 16 A2.8 2.8 0 1 1 13.4 16 A2.8 2.8 0 1 1 19 16",
            false,
        ),
        "sound" => (
            "M4 9.5 L8 9.5 L13 5.5 L13 18.5 L8 14.5 L4 14.5 Z M16.5 9.5 Q18 12 16.5 14.5 M19 7 Q22.5 12 19 17",
            false,
        ),
        "clipboard" => (
            "M8.5 5 L6 5 L6 21 L18 21 L18 5 L15.5 5 M9 3 L15 3 L15 7 L9 7 Z",
            false,
        ),
        "bell" => (
            "M6 16 L6 11 A6 6 0 0 1 18 11 L18 16 L20 18 L4 18 Z M10 21 L14 21",
            false,
        ),
        "clock" => (
            "M12 3 A9 9 0 1 0 12 21 A9 9 0 1 0 12 3 M12 7 L12 12 L15.5 14",
            false,
        ),
        "gauge" => ("M4.2 17 A8.5 8.5 0 1 1 19.8 17 M12 14.5 L16 9", false),
        "gear" => (
            "M4 7 L20 7 M4 17 L20 17 M9 4.5 L9 9.5 M15 14.5 L15 19.5",
            false,
        ),
        _ => return None,
    };
    Some((path, filled))
}

pub fn badge_shape(kind: &str, color: Color) -> Option<Shape> {
    let (path, filled) = badge_path(kind)?;
    let shape = if filled {
        Shape::new().fill_svg(path, color)
    } else {
        Shape::new().stroke_svg(path, 1.35, LineCap::Round, color)
    };
    Some(shape.view_box(24.0, 24.0))
}

/// RECA's large four-point star, centered at (0, 0) in a 280×280 box.
pub const BIG_STAR_SVG: &str =
    "M140 0 Q156 124 280 140 Q156 156 140 280 Q124 156 0 140 Q124 124 140 0 Z";

/// RECA's small four-point star, centered in an 88×88 box.
pub const SMALL_STAR_SVG: &str = "M44 0 Q50 38 88 44 Q50 50 44 88 Q38 50 0 44 Q38 38 44 0 Z";

pub fn big_star_shape(color: Color) -> Shape {
    Shape::new()
        .fill_svg(BIG_STAR_SVG, color)
        .view_box(280.0, 280.0)
}

pub fn small_star_shape(color: Color) -> Shape {
    Shape::new()
        .fill_svg(SMALL_STAR_SVG, color)
        .view_box(88.0, 88.0)
}
