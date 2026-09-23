use std::{fs::OpenOptions, io::Write};

pub fn write(message: impl AsRef<str>) {
    let Some(root) = dirs::state_dir() else {
        return;
    };
    let directory = root.join("reca");
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("debug.log"))
    {
        let timestamp = chrono::Utc::now().to_rfc3339();
        let _ = writeln!(file, "{timestamp} {}", message.as_ref());
    }
}
