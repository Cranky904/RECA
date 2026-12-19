//! Optional Poppler backend. No shell interpolation or network access.
use super::extract::{Page, id};
use std::{
    fs,
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

struct Temp(std::path::PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("source.pdf"));
        let _ = fs::remove_dir(&self.0);
    }
}
pub fn extract_pdf(url: &str, bytes: &[u8], timeout: u64) -> Result<Page, String> {
    let dir = std::env::temp_dir().join(format!("reca-web-pdf-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).map_err(|_| "Could not create private PDF staging directory")?;
    let temp = Temp(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp.0, fs::Permissions::from_mode(0o700))
            .map_err(|_| "Could not protect PDF staging directory")?;
    }
    let source = temp.0.join("source.pdf");
    crate::secrets::write_private_result(&source, bytes)
        .map_err(|_| "Could not stage bounded PDF")?;
    let mut command = Command::new("pdftotext");
    command
        .args([
            "-layout", "-enc", "UTF-8", "-f", "1", "-l", "100", "-nopgbrk",
        ])
        .arg(&source)
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child=command.spawn().map_err(|_|"PDF reading requires Poppler pdftotext on PATH (NixOS: nix-shell -p poppler-utils); no package was installed")?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || read_bounded(stdout, 2 * 1024 * 1024));
    let errors = std::thread::spawn(move || read_bounded(stderr, 1000));
    let deadline = Instant::now() + Duration::from_secs(timeout.clamp(1, 30));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let (text, _truncated) = reader.join().map_err(|_| "PDF reader failed")??;
    let _ = errors.join();
    if !status.is_some_and(|s| s.success()) {
        return Err("PDF extraction failed or exceeded its timeout".into());
    }
    let content = String::from_utf8_lossy(&text)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>();
    if content.trim().is_empty() {
        return Err("PDF has no extractable text; scanned-image OCR is not supported".into());
    }
    Ok(Page {
        id: id(url),
        url: url.into(),
        title: "PDF document (first 100 pages)".into(),
        content,
        links: vec![],
        published: None,
        modified: None,
        fetched_at: chrono::Utc::now().to_rfc3339(),
        bytes: bytes.len(),
        // The backend is explicitly page-limited; do not imply a full PDF was read.
        truncated: true,
        etag: None,
        last_modified: None,
    })
}
fn read_bounded(mut reader: impl Read, max: usize) -> Result<(Vec<u8>, bool), String> {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buffer = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buffer)
            .map_err(|_| "PDF output read failed")?;
        if n == 0 {
            break;
        }
        let take = n.min(max.saturating_sub(kept.len()));
        kept.extend_from_slice(&buffer[..take]);
        truncated |= take < n;
    }
    Ok((kept, truncated))
}
