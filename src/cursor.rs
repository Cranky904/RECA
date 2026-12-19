//! While RECA controls the computer, the cursor's outline turns blue. RECA
//! derives a recoloured copy of the user's XCursor theme (white → blue, black
//! stays black, anti-aliasing preserved) once, then switches between the two
//! with `hyprctl setcursor`.

use crate::{config, input::hyprland_request};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

const VERSION: &str = "1";

pub struct Cursor {
    theme: String,
    size: u32,
    tinted: String,
    marker: PathBuf,
    active: bool,
}

impl Cursor {
    /// Prepares the tinted theme (generating it if needed) and restores the
    /// normal cursor if a previous run crashed while it was blue.
    pub fn prepare(theme: &str, size: u32, color: &str) -> Result<Self> {
        let rgb = parse_color(color)?;
        let source = find_theme(theme)?;
        let tinted = format!("{theme}-RECA");
        let target = icons_dir()?.join(&tinted);
        let stamp = format!("{}|{color}|{VERSION}", source.display());
        let stamp_path = target.join(".reca-source");
        if std::fs::read_to_string(&stamp_path).ok().as_deref() != Some(stamp.as_str()) {
            generate(&source, &target, theme, rgb)?;
            std::fs::write(&stamp_path, stamp)?;
        }
        let marker = config::runtime_dir().join("reca-cursor-active");
        let mut cursor = Self {
            theme: theme.to_owned(),
            size,
            tinted,
            marker,
            active: false,
        };
        if cursor.marker.exists() {
            cursor.active = true;
            cursor.set(false);
        }
        Ok(cursor)
    }

    pub fn set(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        let theme = if active { &self.tinted } else { &self.theme };
        match hyprland_request(&format!("setcursor {theme} {}", self.size)) {
            Ok(reply) if reply.trim() == "ok" => {
                self.active = active;
                if active {
                    let _ = std::fs::write(&self.marker, b"");
                } else {
                    let _ = std::fs::remove_file(&self.marker);
                }
            }
            Ok(reply) => eprintln!("reca: Hyprland refused the cursor theme: {}", reply.trim()),
            Err(error) => eprintln!("reca: could not change the cursor: {error:#}"),
        }
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        self.set(false);
    }
}

fn icons_dir() -> Result<PathBuf> {
    Ok(dirs::data_dir()
        .context("no user data directory")?
        .join("icons"))
}

fn find_theme(theme: &str) -> Result<PathBuf> {
    let mut search: Vec<PathBuf> = std::env::var("XCURSOR_PATH")
        .ok()
        .map(|paths| paths.split(':').map(PathBuf::from).collect())
        .unwrap_or_default();
    if let Some(home) = dirs::home_dir() {
        search.push(home.join(".icons"));
        search.push(home.join(".local/share/icons"));
        search.push(home.join(".nix-profile/share/icons"));
    }
    if let Ok(user) = std::env::var("USER") {
        search.push(PathBuf::from(format!(
            "/etc/profiles/per-user/{user}/share/icons"
        )));
    }
    search.push(PathBuf::from("/run/current-system/sw/share/icons"));
    search.push(PathBuf::from("/usr/share/icons"));
    search
        .into_iter()
        .map(|dir| dir.join(theme))
        .find(|dir| dir.join("cursors").is_dir())
        .with_context(|| format!("cursor theme {theme:?} not found"))
}

fn generate(source: &Path, target: &Path, theme: &str, rgb: [u8; 3]) -> Result<()> {
    let cursors = target.join("cursors");
    if target.exists() {
        std::fs::remove_dir_all(target)
            .with_context(|| format!("replacing {}", target.display()))?;
    }
    std::fs::create_dir_all(&cursors)?;
    std::fs::write(
        target.join("index.theme"),
        format!(
            "[Icon Theme]\nName={theme} (RECA)\nComment=Shown while RECA controls the computer\nInherits={theme}\n"
        ),
    )?;
    for entry in std::fs::read_dir(source.join("cursors"))? {
        let entry = entry?;
        let path = entry.path();
        let destination = cursors.join(entry.file_name());
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            let link = std::fs::read_link(&path)?;
            std::os::unix::fs::symlink(link, &destination)?;
            continue;
        }
        let bytes = std::fs::read(&path)?;
        match tint(&bytes, rgb) {
            Ok(tinted) => std::fs::write(&destination, tinted)?,
            // Not an XCursor file: copy it unchanged.
            Err(_) => std::fs::write(&destination, bytes)?,
        }
    }
    Ok(())
}

fn parse_color(color: &str) -> Result<[u8; 3]> {
    let hex = color.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("cursor_color must look like #3B82F6");
    }
    let value = u32::from_str_radix(hex, 16)?;
    Ok([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let slice = bytes
        .get(offset..offset + 4)
        .context("truncated cursor file")?;
    Ok(u32::from_le_bytes(slice.try_into()?))
}

/// Recolours every image in an XCursor file: brightness becomes the tint,
/// so white turns into the tint colour and black stays black.
fn tint(bytes: &[u8], rgb: [u8; 3]) -> Result<Vec<u8>> {
    const IMAGE: u32 = 0xfffd_0002;
    if bytes.get(0..4) != Some(b"Xcur") {
        bail!("not an XCursor file");
    }
    let mut out = bytes.to_vec();
    let toc_count = read_u32(bytes, 12)? as usize;
    for index in 0..toc_count {
        let entry = 16 + index * 12;
        if read_u32(bytes, entry)? != IMAGE {
            continue;
        }
        let position = read_u32(bytes, entry + 8)? as usize;
        let header = read_u32(bytes, position)? as usize;
        let width = read_u32(bytes, position + 16)? as usize;
        let height = read_u32(bytes, position + 20)? as usize;
        let start = position + header;
        let end = start + width * height * 4;
        if end > out.len() {
            bail!("truncated cursor image");
        }
        for pixel in out[start..end].chunks_exact_mut(4) {
            // Little-endian ARGB, premultiplied: [b, g, r, a].
            let alpha = pixel[3] as u32;
            if alpha == 0 {
                continue;
            }
            let brightness = pixel[0].max(pixel[1]).max(pixel[2]) as u32; // already × alpha
            pixel[0] = (rgb[2] as u32 * brightness / 255) as u8;
            pixel[1] = (rgb[1] as u32 * brightness / 255) as u8;
            pixel[2] = (rgb[0] as u32 * brightness / 255) as u8;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor_file(pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut file = Vec::new();
        for value in [u32::from_le_bytes(*b"Xcur"), 16, 0x1_0000, 1] {
            file.extend(value.to_le_bytes());
        }
        for value in [0xfffd_0002u32, 24, 28] {
            file.extend(value.to_le_bytes());
        }
        for value in [36u32, 0xfffd_0002, 24, 1, pixels.len() as u32, 1, 0, 0, 0] {
            file.extend(value.to_le_bytes());
        }
        for pixel in pixels {
            file.extend(pixel);
        }
        file
    }

    #[test]
    fn white_becomes_tint_and_black_stays() {
        // [b, g, r, a]: opaque white, opaque black, half-transparent white.
        let file = cursor_file(&[[255, 255, 255, 255], [0, 0, 0, 255], [128, 128, 128, 128]]);
        let tinted = tint(&file, [0x3b, 0x82, 0xf6]).unwrap();
        let pixels = &tinted[tinted.len() - 12..];
        assert_eq!(&pixels[0..4], &[0xf6, 0x82, 0x3b, 255]);
        assert_eq!(&pixels[4..8], &[0, 0, 0, 255]);
        assert_eq!(pixels[11], 128);
        assert_eq!(pixels[8], (0xf6u32 * 128 / 255) as u8);
    }

    #[test]
    fn colors_must_be_hex() {
        assert_eq!(parse_color("#3B82F6").unwrap(), [0x3b, 0x82, 0xf6]);
        assert!(parse_color("blue").is_err());
    }
}
