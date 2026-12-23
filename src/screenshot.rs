//! Fast screenshots for the agent: `grim` captures straight to a downscaled
//! JPEG on stdout (no temporary files, no re-encoding), sized for vision
//! models. Hyprland supplies monitor and window geometry.

use crate::input::hyprland_request;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::process::Command;

pub const DEFAULT_MAX_SIZE: u32 = 1568;
/// Claude Code scales larger pictures down to this before Claude sees them.
/// Coordinates read off those would mean another place on the desktop.
pub const LARGEST: u32 = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Monitor,
    Window,
    All,
    /// A rectangle in desktop (global logical) coordinates.
    Region {
        x: i64,
        y: i64,
        width: u32,
        height: u32,
    },
    /// A rectangle of this size centred on the mouse cursor.
    Cursor {
        width: u32,
        height: u32,
    },
}

pub struct Shot {
    pub jpeg: Vec<u8>,
    pub description: String,
    pub mapping: Mapping,
}

/// How image pixels map back to desktop (global logical) coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mapping {
    pub origin_x: i64,
    pub origin_y: i64,
    /// Image pixels per desktop pixel.
    pub scale: f64,
    /// The image's size in pixels.
    pub width: f64,
    pub height: f64,
}

impl Mapping {
    /// Fails for a point outside the image: it was read off another, earlier
    /// one, and whatever is there on the desktop isn't what was meant.
    pub fn to_desktop(&self, x: f64, y: f64) -> Result<(f64, f64)> {
        // The size is rounded.
        if !(-1.0..=self.width + 1.0).contains(&x) || !(-1.0..=self.height + 1.0).contains(&y) {
            bail!(
                "{x},{y} is outside your latest screenshot, which is {}x{} pixels. Coordinates always refer to that one: take a new screenshot of the place you mean, or pass coordinates=\"desktop\"",
                self.width,
                self.height
            );
        }
        Ok((
            self.origin_x as f64 + x / self.scale,
            self.origin_y as f64 + y / self.scale,
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub label: String,
    pub x: i64,
    pub y: i64,
    pub width: f64,
    pub height: f64,
}

impl Region {
    fn grim_geometry(&self) -> String {
        format!(
            "{},{} {}x{}",
            self.x,
            self.y,
            self.width.round() as i64,
            self.height.round() as i64
        )
    }
}

pub async fn capture(target: Target, monitor: Option<&str>, max_size: u32) -> Result<Shot> {
    let started = Instant::now();
    let max_size = max_size.clamp(256, LARGEST);
    let monitors = hyprland("monitors").await?;
    let mut args: Vec<String> = Vec::new();
    let region = match target {
        Target::Monitor => {
            let region = pick_monitor(&monitors, monitor)?;
            args.extend(["-o".into(), region.label.clone()]);
            region
        }
        Target::Window => {
            let window = hyprland("activewindow").await?;
            let region = window_region(&window)?;
            args.extend(["-g".into(), region.grim_geometry()]);
            region
        }
        Target::All => desktop_region(&monitors)?,
        Target::Region {
            x,
            y,
            width,
            height,
        } => {
            let region = clamp_to_desktop(
                &monitors,
                Region {
                    label: format!("the region {x},{y} {width}x{height}"),
                    x,
                    y,
                    width: width as f64,
                    height: height as f64,
                },
            )?;
            args.extend(["-g".into(), region.grim_geometry()]);
            region
        }
        Target::Cursor { width, height } => {
            let cursor = hyprland("cursorpos").await?;
            let (cx, cy) = (
                cursor["x"].as_i64().unwrap_or(0),
                cursor["y"].as_i64().unwrap_or(0),
            );
            let region = clamp_to_desktop(
                &monitors,
                Region {
                    label: format!("the area around the cursor ({cx},{cy})"),
                    x: cx - width as i64 / 2,
                    y: cy - height as i64 / 2,
                    width: width as f64,
                    height: height as f64,
                },
            )?;
            args.extend(["-g".into(), region.grim_geometry()]);
            region
        }
    };
    let scale = (max_size as f64 / region.width.max(region.height)).min(1.0);
    args.extend([
        "-s".into(),
        format!("{scale:.4}"),
        "-t".into(),
        "jpeg".into(),
        "-q".into(),
        "75".into(),
        "-".into(),
    ]);

    let output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new("grim")
            .args(&args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("grim timed out")?
    .context("could not run grim (is it installed?)")?;
    if !output.status.success() {
        bail!(
            "grim failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if output.stdout.is_empty() {
        bail!("grim returned an empty image");
    }
    let image_width = (region.width * scale).round();
    let image_height = (region.height * scale).round();
    let description = format!(
        "Captured {} at desktop position {},{} ({}x{} logical pixels) in {} ms. The image is about {}x{} pixels (1 image pixel = {:.3} desktop pixels); the mouse tool takes coordinates in this image directly.",
        region.label,
        region.x,
        region.y,
        region.width,
        region.height,
        started.elapsed().as_millis(),
        image_width,
        image_height,
        1.0 / scale,
    );
    Ok(Shot {
        jpeg: output.stdout,
        description,
        mapping: Mapping {
            origin_x: region.x,
            origin_y: region.y,
            scale,
            width: image_width,
            height: image_height,
        },
    })
}

/// Asks Hyprland directly; starting `hyprctl` would take a third of the time
/// a whole screenshot does.
async fn hyprland(what: &str) -> Result<Value> {
    let request = format!("j/{what}");
    let reply = tokio::task::spawn_blocking(move || hyprland_request(&request)).await??;
    serde_json::from_str(&reply).with_context(|| format!("unexpected reply about {what}"))
}

/// Keeps a requested rectangle on the monitor it mostly covers, so grim
/// doesn't fail on areas outside every output.
fn clamp_to_desktop(monitors: &Value, region: Region) -> Result<Region> {
    let (cx, cy) = (
        region.x as f64 + region.width / 2.0,
        region.y as f64 + region.height / 2.0,
    );
    let monitor = monitors
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(monitor_region)
        .find(|m| {
            cx >= m.x as f64
                && cx < m.x as f64 + m.width
                && cy >= m.y as f64
                && cy < m.y as f64 + m.height
        })
        .context("that region isn't on any monitor")?;
    let width = region.width.clamp(16.0, monitor.width);
    let height = region.height.clamp(16.0, monitor.height);
    let x = (region.x as f64).clamp(monitor.x as f64, monitor.x as f64 + monitor.width - width);
    let y = (region.y as f64).clamp(monitor.y as f64, monitor.y as f64 + monitor.height - height);
    Ok(Region {
        label: region.label,
        x: x.round() as i64,
        y: y.round() as i64,
        width,
        height,
    })
}

/// Logical size, accounting for scale and rotation.
pub fn monitor_region(monitor: &Value) -> Option<Region> {
    let scale = monitor["scale"]
        .as_f64()
        .filter(|s| *s > 0.0)
        .unwrap_or(1.0);
    let mut width = monitor["width"].as_f64()? / scale;
    let mut height = monitor["height"].as_f64()? / scale;
    if monitor["transform"].as_i64().unwrap_or(0) % 2 == 1 {
        std::mem::swap(&mut width, &mut height);
    }
    Some(Region {
        label: monitor["name"].as_str()?.to_owned(),
        x: monitor["x"].as_i64()?,
        y: monitor["y"].as_i64()?,
        width,
        height,
    })
}

pub fn pick_monitor(monitors: &Value, name: Option<&str>) -> Result<Region> {
    let list = monitors
        .as_array()
        .context("unexpected hyprctl monitors output")?;
    let chosen = match name.filter(|name| !name.trim().is_empty()) {
        Some(name) => list
            .iter()
            .find(|monitor| monitor["name"].as_str() == Some(name))
            .with_context(|| {
                format!(
                    "no monitor named {name:?}; available: {}",
                    list.iter()
                        .filter_map(|monitor| monitor["name"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?,
        None => list
            .iter()
            .find(|monitor| monitor["focused"].as_bool() == Some(true))
            .or_else(|| list.first())
            .context("no monitors")?,
    };
    monitor_region(chosen).context("unexpected monitor description")
}

fn window_region(window: &Value) -> Result<Region> {
    let at = window["at"].as_array().filter(|at| at.len() == 2);
    let size = window["size"].as_array().filter(|size| size.len() == 2);
    let (Some(at), Some(size)) = (at, size) else {
        bail!("no window is focused");
    };
    let title = window["title"].as_str().unwrap_or_default();
    let class = window["class"].as_str().unwrap_or("window");
    Ok(Region {
        label: if title.is_empty() {
            format!("the active window ({class})")
        } else {
            format!("the active window ({class}: {title})")
        },
        x: at[0].as_i64().unwrap_or(0),
        y: at[1].as_i64().unwrap_or(0),
        width: size[0].as_f64().unwrap_or(0.0).max(1.0),
        height: size[1].as_f64().unwrap_or(0.0).max(1.0),
    })
}

fn desktop_region(monitors: &Value) -> Result<Region> {
    let regions: Vec<Region> = monitors
        .as_array()
        .context("unexpected hyprctl monitors output")?
        .iter()
        .filter_map(monitor_region)
        .collect();
    if regions.is_empty() {
        bail!("no monitors");
    }
    let left = regions.iter().map(|r| r.x).min().unwrap_or(0);
    let top = regions.iter().map(|r| r.y).min().unwrap_or(0);
    let right = regions
        .iter()
        .map(|r| r.x as f64 + r.width)
        .fold(f64::MIN, f64::max);
    let bottom = regions
        .iter()
        .map(|r| r.y as f64 + r.height)
        .fold(f64::MIN, f64::max);
    Ok(Region {
        label: format!("all {} monitors", regions.len()),
        x: left,
        y: top,
        width: right - left as f64,
        height: bottom - top as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn monitors() -> Value {
        json!([
            {"name": "HDMI-A-4", "width": 1920, "height": 1080, "scale": 1.0, "x": 0, "y": 0, "focused": false, "transform": 0},
            {"name": "DP-4", "width": 2560, "height": 1440, "scale": 1.25, "x": 1920, "y": -200, "focused": true, "transform": 1}
        ])
    }

    #[test]
    fn focused_monitor_uses_logical_rotated_size() {
        let region = pick_monitor(&monitors(), None).unwrap();
        assert_eq!(region.label, "DP-4");
        assert_eq!((region.width, region.height), (1152.0, 2048.0));
        assert!(pick_monitor(&monitors(), Some("nope")).is_err());
    }

    #[test]
    fn desktop_spans_negative_offsets() {
        let region = desktop_region(&monitors()).unwrap();
        assert_eq!((region.x, region.y), (0, -200));
        assert_eq!((region.width, region.height), (3072.0, 2048.0));
    }

    #[test]
    fn regions_stay_on_one_monitor() {
        let region = |x, y, width, height| Region {
            label: String::new(),
            x,
            y,
            width,
            height,
        };
        let clamped = clamp_to_desktop(&monitors(), region(-100, -50, 400.0, 300.0)).unwrap();
        assert_eq!((clamped.x, clamped.y), (0, 0));
        let clamped = clamp_to_desktop(&monitors(), region(1700, 900, 400.0, 300.0)).unwrap();
        assert_eq!((clamped.x, clamped.y, clamped.width), (1520, 780, 400.0));
        assert!(clamp_to_desktop(&monitors(), region(9000, 9000, 10.0, 10.0)).is_err());
    }

    #[test]
    fn points_outside_the_image_are_refused() {
        let mapping = Mapping {
            origin_x: 1920,
            origin_y: -200,
            scale: 0.5,
            width: 800.0,
            height: 450.0,
        };
        assert_eq!(mapping.to_desktop(100.0, 50.0).unwrap(), (2120.0, -100.0));
        assert_eq!(mapping.to_desktop(800.0, 450.0).unwrap(), (3520.0, 700.0));
        for (x, y) in [(500.0, 700.0), (900.0, 20.0), (-5.0, 20.0)] {
            let error = mapping.to_desktop(x, y).unwrap_err().to_string();
            assert!(error.contains("800x450"), "{error}");
        }
    }

    #[test]
    fn missing_window_is_an_error() {
        assert!(window_region(&json!({})).is_err());
    }
}
