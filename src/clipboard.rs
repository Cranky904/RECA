//! The Wayland clipboard through wl-clipboard. Reading happens in the
//! agent's tool process; writing goes through the daemon, because `wl-copy`
//! keeps serving the clipboard in the background and must outlive the agent's
//! process group (which RECA stops when a task is cancelled).

use anyhow::{Context, Result, bail};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

/// Images larger than this are saved to a file instead of returned inline.
const INLINE_IMAGE_LIMIT: usize = 3_500_000;

/// Password managers (KeePassXC and others) offer this extra type with what
/// they copy, so clipboard managers leave it alone. RECA does the same: such
/// contents never go to the agent.
const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

pub enum Contents {
    Empty,
    /// A password manager's copy, kept private.
    Secret,
    Text {
        text: String,
        total_chars: usize,
    },
    Image {
        mime: String,
        bytes: Vec<u8>,
    },
}

async fn paste(args: &[&str]) -> Result<Vec<u8>> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new("wl-paste")
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("wl-paste timed out")?
    .context("could not run wl-paste (is wl-clipboard installed?)")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("Nothing is copied") || stderr.contains("No selection") {
            return Ok(Vec::new());
        }
        bail!("wl-paste failed: {}", stderr.trim());
    }
    Ok(output.stdout)
}

pub async fn types() -> Result<Vec<String>> {
    let listing = paste(&["--list-types"]).await?;
    Ok(String::from_utf8_lossy(&listing)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

fn is_secret(types: &[String]) -> bool {
    types.iter().any(|t| t == PASSWORD_HINT)
}

fn image_type(types: &[String]) -> Option<&String> {
    ["image/png", "image/jpeg", "image/webp", "image/gif"]
        .iter()
        .find_map(|wanted| types.iter().find(|t| t == wanted))
}

fn text_type(types: &[String]) -> Option<&String> {
    let starts = |start: &str| types.iter().find(|t| t.starts_with(start));
    let is = |name: &str| types.iter().find(|t| t.as_str() == name);
    starts("text/plain;charset=utf-8")
        .or_else(|| is("text/uri-list"))
        .or_else(|| is("text/plain"))
        .or_else(|| starts("text/"))
        .or_else(|| is("UTF8_STRING"))
}

/// Whether there's nothing in a text but a link or a path.
fn is_address(text: &str) -> bool {
    let text = text.trim();
    text.is_empty()
        || !text.contains(char::is_whitespace)
            && (text.contains("://") || text.starts_with(['/', '~']) || text.starts_with("data:"))
}

pub async fn get(max_chars: usize) -> Result<Contents> {
    let types = types().await?;
    if types.is_empty() {
        return Ok(Contents::Empty);
    }
    if is_secret(&types) {
        return Ok(Contents::Secret);
    }
    let image = image_type(&types);
    let read_image = async |mime: &String| {
        let bytes = paste(&["--no-newline", "--type", mime]).await?;
        anyhow::Ok(Contents::Image {
            mime: mime.clone(),
            bytes,
        })
    };
    let text_type = text_type(&types);
    if let Some(mime) = image
        && !text_type.is_some_and(|text| text.starts_with("text/plain"))
    {
        return read_image(mime).await;
    }
    let Some(text_type) = text_type else {
        bail!(
            "the clipboard holds no text or image (types: {})",
            types.join(", ")
        );
    };
    let bytes = paste(&["--no-newline", "--type", text_type]).await?;
    let text = String::from_utf8_lossy(&bytes);
    // Spreadsheets offer a picture of the cells as well; the words say more.
    // Browsers offer a copied picture's address.
    if let Some(mime) = image
        && is_address(&text)
    {
        return read_image(mime).await;
    }
    let total_chars = text.chars().count();
    Ok(Contents::Text {
        text: text.chars().take(max_chars).collect(),
        total_chars,
    })
}

/// The highlighted text (the primary selection), if any is text.
pub async fn primary_text(max_chars: usize) -> Result<Option<(String, usize)>> {
    let bytes = paste(&["--primary", "--no-newline", "--type", "text"]).await?;
    let text = String::from_utf8_lossy(&bytes);
    if text.trim().is_empty() {
        return Ok(None);
    }
    let total_chars = text.chars().count();
    Ok(Some((text.chars().take(max_chars).collect(), total_chars)))
}

/// A short description for status overviews.
pub async fn preview() -> Result<String> {
    Ok(match get(160).await? {
        Contents::Empty => "empty".into(),
        Contents::Secret => "a password from a password manager (kept private)".into(),
        Contents::Image { mime, bytes } => format!("an image ({mime}, {} KiB)", bytes.len() / 1024),
        Contents::Text { text, total_chars } => format!(
            "{total_chars} characters of text: {:?}{}",
            text.replace('\n', " "),
            if total_chars > 160 { "…" } else { "" }
        ),
    })
}

/// Whether an image should be saved to a file rather than sent inline.
pub fn too_big_to_inline(bytes: &[u8]) -> bool {
    bytes.len() > INLINE_IMAGE_LIMIT
}

/// Puts text, or a file's contents under `mime`, on the clipboard.
pub async fn set(text: Option<&str>, file: Option<&Path>, mime: Option<&str>) -> Result<String> {
    let (bytes, mime, label) = match (text, file) {
        (Some(text), None) => (
            text.as_bytes().to_vec(),
            // wl-copy would guess from the content: words that start like a
            // PDF couldn't be pasted as text, and HTML code would turn into
            // what it describes.
            Some(mime.unwrap_or("text/plain").to_owned()),
            format!("{} characters of text", text.chars().count()),
        ),
        (None, Some(path)) => {
            let bytes =
                std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            let guessed = match path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_lowercase)
                .as_deref()
            {
                Some("png") => Some("image/png"),
                Some("jpg" | "jpeg") => Some("image/jpeg"),
                Some("webp") => Some("image/webp"),
                Some("gif") => Some("image/gif"),
                Some("svg") => Some("image/svg+xml"),
                Some("html" | "htm") => Some("text/html"),
                _ => None,
            };
            let mime = mime.map(str::to_owned).or(guessed.map(str::to_owned));
            let label = format!("{} ({})", path.display(), mime.as_deref().unwrap_or("text"));
            (bytes, mime, label)
        }
        _ => bail!("give either text or file"),
    };
    if bytes.len() > 50_000_000 {
        bail!("that is too large for the clipboard (over 50 MB)");
    }
    let mut command = Command::new("wl-copy");
    if let Some(mime) = &mime {
        command.args(["--type", mime]);
    }
    let mut child = command
        .stdin(Stdio::piped())
        // The forked server inherits these; pipes would never reach EOF.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("could not run wl-copy (is wl-clipboard installed?)")?;
    let mut stdin = child.stdin.take().context("wl-copy has no stdin")?;
    stdin.write_all(&bytes).await?;
    drop(stdin);
    // wl-copy forks a server that keeps the selection and its parent exits.
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .context("wl-copy timed out")??;
    if !status.success() {
        bail!("wl-copy failed ({status})");
    }
    Ok(format!("Copied {label} to the clipboard."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_preferred_in_a_sensible_order() {
        let types: Vec<String> = ["text/plain", "image/jpeg", "image/png"]
            .iter()
            .map(|t| t.to_string())
            .collect();
        assert_eq!(image_type(&types).map(String::as_str), Some("image/png"));
        assert_eq!(image_type(&types[..1]), None);
    }

    #[test]
    fn plain_text_is_preferred_and_addresses_recognised() {
        let best = |types: &[&str]| {
            let types: Vec<String> = types.iter().map(|t| t.to_string()).collect();
            text_type(&types).cloned().unwrap_or_default()
        };
        assert_eq!(best(&["text/html", "text/plain"]), "text/plain");
        assert_eq!(best(&["text/plain", "text/uri-list"]), "text/uri-list");
        assert_eq!(
            best(&["text/uri-list", "text/plain;charset=utf-8"]),
            "text/plain;charset=utf-8"
        );
        assert_eq!(best(&["text/html", "image/png"]), "text/html");
        assert_eq!(best(&["image/png"]), "");
        for address in ["https://x.y/cat.png\n", "/home/me/cat.png", "", " "] {
            assert!(is_address(address), "{address:?}");
        }
        for text in ["Apple\t3", "Apple", "see https://x.y", "/ or \\"] {
            assert!(!is_address(text), "{text:?}");
        }
    }

    #[test]
    fn password_manager_copies_are_secret() {
        let copied: Vec<String> = ["text/plain;charset=utf-8", "x-kde-passwordManagerHint"]
            .iter()
            .map(|t| t.to_string())
            .collect();
        assert!(is_secret(&copied));
        assert!(!is_secret(&copied[..1]));
    }
}
