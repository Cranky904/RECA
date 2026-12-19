//! Kitty inline images, fed only by actual backend image results. No capture,
//! network requests or filesystem writes happen in the renderer.
use super::workspace::Workspace;
use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use std::{
    fs::OpenOptions,
    io::{Cursor, Read, Write},
};

const MAX_BYTES: usize = 16 * 1024 * 1024;
#[derive(Debug)]
pub struct InlineImage {
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub source_bytes: usize,
    png: Vec<u8>,
}
impl InlineImage {
    pub fn from_path(path: &str, workspace: &Workspace) -> Result<Self> {
        let path = workspace.resolve(path, false)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(&path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            bail!("image must be a regular file under 16 MiB");
        }
        let mut data = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
        Self::from_bytes(path.to_string_lossy().into_owned(), data)
    }
    pub fn from_base64(label: String, data: &str) -> Result<Self> {
        if data.len() > MAX_BYTES * 4 / 3 + 4 {
            bail!("inline image exceeds 16 MiB");
        }
        Self::from_bytes(
            label,
            STANDARD.decode(data).context("decoding backend image")?,
        )
    }
    pub(super) fn from_bytes(label: String, bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() > MAX_BYTES {
            bail!("inline image exceeds 16 MiB");
        }
        let mut reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().context("decoding actual inline image")?;
        if image.width() == 0 || image.height() == 0 {
            bail!("empty image");
        }
        let (width, height) = (image.width(), image.height());
        let mut png = Cursor::new(Vec::new());
        let preview = if width > 2048 || height > 2048 {
            image.thumbnail(2048, 2048)
        } else {
            image
        };
        preview.write_to(&mut png, ImageFormat::Png)?;
        Ok(Self {
            label,
            width,
            height,
            source_bytes: bytes.len(),
            png: png.into_inner(),
        })
    }
    pub fn metadata(&self) -> String {
        format!(
            "{} · {}×{} · {:.1} KiB",
            super::render::safe_text(&self.label),
            self.width,
            self.height,
            self.source_bytes as f64 / 1024.0
        )
    }
    /// Specify a single axis, as RECA does: Kitty scales the other axis in
    /// pixels so cell rounding never stretches the image's aspect ratio.
    fn geometry(
        &self,
        columns: u16,
        rows: u16,
        cell: crate::image_render::CellSize,
    ) -> (String, u16) {
        let columns = columns.saturating_sub(2).clamp(1, 120);
        let rows = rows.saturating_sub(5).clamp(1, 30);
        let height_at_width = self.height as f64 * columns as f64 * cell.width / self.width as f64;
        if height_at_width <= rows as f64 * cell.height {
            (
                format!("c={columns}"),
                (height_at_width / cell.height).ceil().max(1.0) as u16,
            )
        } else {
            (format!("r={rows}"), rows)
        }
    }
    pub fn write_kitty(
        &self,
        out: &mut impl Write,
        columns: u16,
        rows: u16,
        cell: crate::image_render::CellSize,
    ) -> Result<()> {
        let (geometry, occupied) = self.geometry(columns, rows, cell);
        let id =
            u32::from_be_bytes(uuid::Uuid::new_v4().as_bytes()[..4].try_into().unwrap()).max(1);
        // Make room before placing, so even a capture at the bottom margin
        // appears in full. Cursor movement is confined to these reserved rows.
        for _ in 0..occupied {
            out.write_all(b"\r\n")?;
        }
        write!(out, "\x1b[{occupied}A\r")?;
        let encoded = STANDARD.encode(&self.png);
        let chunks = encoded.as_bytes().chunks(4096);
        let count = chunks.len();
        for (i, chunk) in chunks.enumerate() {
            let more = usize::from(i + 1 < count);
            if i == 0 {
                write!(
                    out,
                    "\x1b_Ga=T,f=100,t=d,i={id},{geometry},C=1,q=2,m={more};"
                )?;
            } else {
                write!(out, "\x1b_Gm={more};")?;
            }
            out.write_all(chunk)?;
            out.write_all(b"\x1b\\")?;
        }
        // Reserve actual scrolling text rows. Do not clear graphics or switch
        // screens: earlier screenshots remain in Kitty's normal scrollback.
        write!(out, "\x1b[{occupied}B\r")?;
        out.flush()?;
        Ok(())
    }
}
pub fn kitty_supported(tty: bool) -> bool {
    tty && std::env::var_os("TMUX").is_none()
        && std::env::var_os("STY").is_none()
        && std::env::var("TERM").unwrap_or_default() != "dumb"
        && (std::env::var_os("KITTY_WINDOW_ID").is_some()
            || std::env::var("TERM").is_ok_and(|t| t.contains("kitty")))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn actual_image() -> InlineImage {
        let image = image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 20, 30, 255]));
        let mut data = Cursor::new(Vec::new());
        image.write_to(&mut data, ImageFormat::Png).unwrap();
        InlineImage::from_bytes("received.png".into(), data.into_inner()).unwrap()
    }
    #[test]
    fn only_valid_real_images_are_accepted() {
        assert!(InlineImage::from_base64("fake".into(), "bm90IGFuIGltYWdl").is_err());
        assert_eq!((actual_image().width, actual_image().height), (4, 2));
    }
    #[test]
    fn kitty_protocol_contains_real_pixels_and_preserves_aspect() {
        let image = actual_image();
        let mut output = Vec::new();
        image
            .write_kitty(
                &mut output,
                80,
                24,
                crate::image_render::CellSize::default(),
            )
            .unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("a=T,f=100,t=d"));
        assert!(text.contains("r=19") && !text.contains("c="));
        let data = text
            .split_once(';')
            .unwrap()
            .1
            .split("\x1b\\")
            .next()
            .unwrap();
        let decoded = STANDARD.decode(data).unwrap();
        assert_eq!(image::load_from_memory(&decoded).unwrap().width(), 4);
    }
    #[test]
    fn image_paths_obey_workspace_permissions() {
        let w = Workspace::new(std::env::temp_dir().join("not-a-workspace"), false);
        assert!(InlineImage::from_path("/etc/passwd", &w).is_err());
        assert!(InlineImage::from_path("../secret.png", &w).is_err());
    }
    #[test]
    fn chunked_protocol_round_trips_actual_image_pixels() {
        let mut seed = 1u32;
        let image = image::RgbaImage::from_fn(128, 64, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            image::Rgba([seed as u8, (seed >> 8) as u8, (seed >> 16) as u8, 255])
        });
        let expected = *image.get_pixel(90, 40);
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, ImageFormat::Png).unwrap();
        let picture =
            InlineImage::from_bytes("actual noisy image".into(), png.into_inner()).unwrap();
        let mut output = Vec::new();
        picture
            .write_kitty(
                &mut output,
                100,
                30,
                crate::image_render::CellSize::default(),
            )
            .unwrap();
        let text = String::from_utf8(output).unwrap();
        let chunks: Vec<_> = text
            .split("\x1b_G")
            .skip(1)
            .map(|part| {
                part.split_once(';')
                    .unwrap()
                    .1
                    .split("\x1b\\")
                    .next()
                    .unwrap()
            })
            .collect();
        assert!(chunks.len() > 1);
        let decoded = STANDARD.decode(chunks.join("")).unwrap();
        let actual = image::load_from_memory(&decoded).unwrap().into_rgba8();
        assert_eq!(*actual.get_pixel(90, 40), expected);
    }
}
