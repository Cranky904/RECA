use crate::app::{App, Attachment, AttachmentKind};
use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::ImageFormat;
use ratatui::layout::Rect;
use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    io::{Cursor, Write},
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellSize {
    pub width: f64,
    pub height: f64,
}

impl Default for CellSize {
    fn default() -> Self {
        Self {
            width: 1.0,
            height: 2.0,
        }
    }
}

impl CellSize {
    pub fn detect() -> Self {
        crossterm::terminal::window_size()
            .ok()
            .and_then(Self::from_window_size)
            .unwrap_or_default()
    }

    fn from_window_size(size: crossterm::terminal::WindowSize) -> Option<Self> {
        if size.columns == 0 || size.rows == 0 || size.width == 0 || size.height == 0 {
            return None;
        }
        Some(Self {
            width: f64::from(size.width) / f64::from(size.columns),
            height: f64::from(size.height) / f64::from(size.rows),
        })
    }
}

#[derive(Debug, Clone)]
pub struct ImagePlacement {
    pub attachment: Attachment,
    pub message_id: Option<Uuid>,
    pub rect: Rect,
    pub cell_size: CellSize,
    pub viewport: Rect,
    pub scroll: usize,
}

pub struct ImageRenderer {
    backend: Backend,
}

enum Backend {
    Kitty(KittyRenderer),
    TextOnly,
}

struct KittyRenderer {
    transmitted: HashSet<Uuid>,
    placed: HashMap<Uuid, (Rect, CellSize)>,
}

impl ImageRenderer {
    pub fn detect() -> Self {
        let kitty = std::env::var_os("KITTY_WINDOW_ID").is_some()
            || std::env::var("TERM").is_ok_and(|term| term.contains("kitty"));
        Self {
            backend: if kitty {
                Backend::Kitty(KittyRenderer {
                    transmitted: HashSet::new(),
                    placed: HashMap::new(),
                })
            } else {
                Backend::TextOnly
            },
        }
    }

    pub fn begin_frame(&mut self) -> Result<()> {
        Ok(())
    }

    pub fn render(&mut self, app: &App, placements: &[ImagePlacement]) -> Result<()> {
        let Backend::Kitty(renderer) = &mut self.backend else {
            return Ok(());
        };
        if let Err(error) = renderer.render(app, placements) {
            self.backend = Backend::TextOnly;
            return Err(error);
        }
        Ok(())
    }
}

impl KittyRenderer {
    fn render(&mut self, app: &App, placements: &[ImagePlacement]) -> Result<()> {
        let live = app
            .chats
            .iter()
            .flat_map(|chat| chat.messages.iter())
            .flat_map(|message| message.attachments.iter())
            .chain(app.pending_attachments.iter())
            .filter(is_image)
            .map(|attachment| attachment.id)
            .chain(placements.iter().map(|placement| placement.attachment.id))
            .collect::<HashSet<_>>();
        let mut output = std::io::stdout().lock();
        write!(output, "\x1b7")?;
        let desired = placements
            .iter()
            .map(|placement| {
                (
                    placement.attachment.id,
                    (placement.rect, placement.cell_size),
                )
            })
            .collect::<HashMap<_, _>>();
        for id in self
            .placed
            .keys()
            .filter(|id| desired.get(id) != self.placed.get(id))
            .copied()
            .collect::<Vec<_>>()
        {
            write!(output, "{}", delete_placement_command(id))?;
            self.placed.remove(&id);
        }
        for stale in self
            .transmitted
            .difference(&live)
            .copied()
            .collect::<Vec<_>>()
        {
            write!(output, "\x1b_Ga=d,d=I,i={},q=2\x1b\\", image_id(stale))?;
            self.transmitted.remove(&stale);
        }
        for placement in placements {
            let attachment = &placement.attachment;
            debug_placement(placement);
            if !self.transmitted.contains(&attachment.id) {
                transmit(&mut output, attachment)?;
                self.transmitted.insert(attachment.id);
            }
            let geometry = (placement.rect, placement.cell_size);
            if self.placed.get(&attachment.id) != Some(&geometry) {
                write!(output, "{}", placement_command(placement))?;
                self.placed.insert(attachment.id, geometry);
            }
        }
        write!(output, "\x1b8")?;
        output.flush().context("flushing Kitty image preview")
    }
}

fn placement_command(placement: &ImagePlacement) -> String {
    let rect = placement.rect;
    let width = f64::from(placement.attachment.width.unwrap_or(1).max(1));
    let height = f64::from(placement.attachment.height.unwrap_or(1).max(1));
    // Kitty computes the other axis in pixels, avoiding distortion from cell rounding.
    let size = if f64::from(rect.width) * placement.cell_size.width * height
        <= f64::from(rect.height) * placement.cell_size.height * width
    {
        format!("c={}", rect.width)
    } else {
        format!("r={}", rect.height)
    };
    format!(
        "\x1b[{};{}H\x1b_Ga=p,i={},p={},{},C=1,q=2\x1b\\",
        rect.y + 1,
        rect.x + 1,
        image_id(placement.attachment.id),
        placement_id(placement.attachment.id),
        size,
    )
}

fn debug_placement(placement: &ImagePlacement) {
    let Some(path) = std::env::var_os("RECA_IMAGE_DEBUG") else {
        return;
    };
    let path = if path.is_empty() {
        std::env::temp_dir().join("reca-image-layout.log")
    } else {
        path.into()
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            file,
            "attachment={} message={} calculated={:?} viewport={:?} scroll={} kitty={:?}",
            placement.attachment.id,
            placement
                .message_id
                .map_or_else(|| "pending".into(), |id| id.to_string()),
            placement.rect,
            placement.viewport,
            placement.scroll,
            placement.rect
        );
    }
}

fn is_image(attachment: &&Attachment) -> bool {
    attachment.kind == AttachmentKind::Image
}

fn image_id(id: Uuid) -> u32 {
    let bytes = id.as_bytes();
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).max(1)
}

fn placement_id(id: Uuid) -> u32 {
    let bytes = id.as_bytes();
    u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]).max(1)
}

fn delete_placement_command(id: Uuid) -> String {
    // Kitty's `d=p` selector deletes placements intersecting an x/y cell.
    // A specific (image id, placement id) pair is selected with `d=i`.
    format!(
        "\x1b_Ga=d,d=i,i={},p={},q=2\x1b\\",
        image_id(id),
        placement_id(id)
    )
}

fn transmit(output: &mut impl Write, attachment: &Attachment) -> Result<()> {
    let decoded = image::open(&attachment.path)
        .with_context(|| format!("decoding {}", attachment.path.display()))?;
    let mut png = Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, ImageFormat::Png)
        .context("encoding Kitty preview")?;
    let encoded = STANDARD.encode(png.into_inner());
    let chunks = encoded.as_bytes().chunks(4096).collect::<Vec<_>>();
    for (index, chunk) in chunks.iter().enumerate() {
        let more = usize::from(index + 1 < chunks.len());
        if index == 0 {
            write!(
                output,
                "\x1b_Ga=t,f=100,i={},q=2,m={};{}\x1b\\",
                image_id(attachment.id),
                more,
                std::str::from_utf8(chunk)?
            )?;
        } else {
            write!(
                output,
                "\x1b_Gm={};{}\x1b\\",
                more,
                std::str::from_utf8(chunk)?
            )?;
        }
    }
    Ok(())
}

impl Drop for KittyRenderer {
    fn drop(&mut self) {
        let mut output = std::io::stdout().lock();
        for id in &self.transmitted {
            let _ = write!(output, "\x1b_Ga=d,d=I,i={},q=2\x1b\\", image_id(*id));
        }
        let _ = output.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placements_preserve_aspect_ratio_and_do_not_move_cursor() {
        let attachment = Attachment {
            id: Uuid::new_v4(),
            path: "image.png".into(),
            name: "image.png".into(),
            mime_type: "image/png".into(),
            kind: AttachmentKind::Image,
            size: 1,
            width: Some(1600),
            height: Some(900),
            duration_seconds: None,
            generation: None,
        };
        let mut placement = ImagePlacement {
            attachment,
            message_id: Some(Uuid::new_v4()),
            rect: Rect::new(2, 3, 20, 4),
            cell_size: CellSize::default(),
            viewport: Rect::new(0, 0, 80, 24),
            scroll: 0,
        };
        let command = placement_command(&placement);
        assert!(command.starts_with("\x1b[4;3H"));
        assert!(command.contains(",r=4,C=1,"));
        assert!(!command.contains(",c="));

        placement.rect = Rect::new(2, 3, 7, 2);
        placement.cell_size = CellSize {
            width: 10.0,
            height: 24.0,
        };
        let command = placement_command(&placement);
        assert!(command.contains(",c=7,C=1,"));
        assert!(!command.contains(",r="));

        // The same cell rectangle may need a different limiting axis after a font change.
        placement.cell_size = CellSize {
            width: 10.0,
            height: 16.0,
        };
        assert!(placement_command(&placement).contains(",r=2,C=1,"));
    }

    #[test]
    fn terminal_pixel_metrics_are_validated() {
        use crossterm::terminal::WindowSize;
        assert_eq!(
            CellSize::from_window_size(WindowSize {
                columns: 80,
                rows: 24,
                width: 800,
                height: 576,
            }),
            Some(CellSize {
                width: 10.0,
                height: 24.0
            })
        );
        for (columns, rows, width, height) in [
            (0, 24, 800, 576),
            (80, 0, 800, 576),
            (80, 24, 0, 576),
            (80, 24, 800, 0),
        ] {
            assert_eq!(
                CellSize::from_window_size(WindowSize {
                    columns,
                    rows,
                    width,
                    height,
                }),
                None
            );
        }
    }

    #[test]
    fn targeted_cleanup_uses_image_and_placement_ids() {
        let id = Uuid::new_v4();
        let command = delete_placement_command(id);
        assert!(command.contains("a=d,d=i"));
        assert!(command.contains(&format!("i={}", image_id(id))));
        assert!(command.contains(&format!("p={}", placement_id(id))));
        assert!(!command.contains("d=p"));
    }
}
