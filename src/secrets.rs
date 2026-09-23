use std::{fs, io::Write, path::PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Credentials {
    version: u8,
    openrouter_api_key: String,
}

pub fn get_openrouter_key() -> Result<Option<String>> {
    if let Ok(key) = std::env::var("OPENROUTER_API_KEY")
        && !key.trim().is_empty()
    {
        return Ok(Some(key));
    }
    let path = credentials_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let credentials: Credentials =
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    Ok((!credentials.openrouter_api_key.trim().is_empty())
        .then_some(credentials.openrouter_api_key))
}

pub fn save_openrouter_key(key: &str) -> Result<()> {
    let path = credentials_path()?;
    let parent = path.parent().context("credential path has no parent")?;
    fs::create_dir_all(parent)?;
    restrict_directory(parent)?;

    let temporary = path.with_extension("tmp");
    let value = Credentials {
        version: 1,
        openrouter_api_key: key.to_string(),
    };
    let bytes = serde_json::to_vec_pretty(&value)?;
    write_private_file(&temporary, &bytes)?;
    fs::rename(&temporary, &path).with_context(|| format!("saving {}", path.display()))?;
    restrict_file(&path)
}

pub fn delete_openrouter_key() -> Result<()> {
    let path = credentials_path()?;
    if path.exists() {
        fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}

pub fn key_hint() -> Option<String> {
    let environment = std::env::var("OPENROUTER_API_KEY")
        .ok()
        .filter(|key| !key.trim().is_empty());
    let (key, source) = match environment {
        Some(key) => (key, "environment"),
        None => (get_openrouter_key().ok().flatten()?, "local"),
    };
    Some({
        let suffix = key
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>();
        format!("••••{suffix} · {source}")
    })
}

fn credentials_path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("no user config directory")?
        .join("reca")
        .join("credentials.json"))
}

fn write_private_file(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    restrict_file(path)
}

#[cfg(unix)]
fn restrict_file(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}
#[cfg(not(unix))]
fn restrict_file(_path: &std::path::Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn restrict_directory(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
#[cfg(not(unix))]
fn restrict_directory(_path: &std::path::Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credential_json_round_trips() {
        let encoded = serde_json::to_string(&Credentials {
            version: 1,
            openrouter_api_key: "secret".into(),
        })
        .unwrap();
        let decoded: Credentials = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.openrouter_api_key, "secret");
    }
}
