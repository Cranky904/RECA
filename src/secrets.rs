use std::{fs, io::Write, path::PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Atomically save user configuration/credentials with private permissions.
pub(crate) fn save_private_json(path: &std::path::Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("private file has no parent")?;
    fs::create_dir_all(parent)?;
    restrict_directory(parent)?;
    let temp = parent.join(format!(".reca-save-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        write_private_result(&temp, &serde_json::to_vec_pretty(value)?)?;
        fs::rename(&temp, path)?;
        restrict_file(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[derive(Default, Serialize, Deserialize)]
struct SearchCredentials {
    #[serde(default)]
    version: u8,
    #[serde(default)]
    keys: std::collections::BTreeMap<String, String>,
}
fn search_credentials_path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("no config directory")?
        .join("reca/search-credentials.json"))
}
fn search_credentials() -> Result<SearchCredentials> {
    let path = search_credentials_path()?;
    if !path.exists() {
        return Ok(SearchCredentials::default());
    }
    serde_json::from_slice(&fs::read(path)?).context("invalid search credentials file")
}
pub fn get_search_key(backend: crate::web::SearchBackend) -> Result<Option<String>> {
    if !backend.paid() {
        return Ok(None);
    }
    if let Ok(key) = std::env::var(backend.key_name())
        && !key.trim().is_empty()
    {
        return Ok(Some(key));
    }
    Ok(search_credentials()?
        .keys
        .get(backend.key_name())
        .cloned()
        .filter(|k| !k.trim().is_empty()))
}
pub fn save_search_key(backend: crate::web::SearchBackend, key: &str) -> Result<()> {
    anyhow::ensure!(
        backend.paid(),
        "selected search provider does not need an API key"
    );
    anyhow::ensure!(
        !key.trim().is_empty() && key.len() <= 4096 && !key.contains(['\n', '\r', '\0']),
        "invalid search API key"
    );
    let mut credentials = search_credentials()?;
    credentials.version = 1;
    credentials
        .keys
        .insert(backend.key_name().into(), key.trim().into());
    save_private_json(&search_credentials_path()?, &credentials)
}
pub fn delete_search_key(backend: crate::web::SearchBackend) -> Result<()> {
    let mut credentials = search_credentials()?;
    credentials.keys.remove(backend.key_name());
    save_private_json(&search_credentials_path()?, &credentials)
}
pub fn search_key_hint(backend: crate::web::SearchBackend) -> String {
    if !backend.paid() {
        return "Not required".into();
    }
    match get_search_key(backend) {
        Ok(Some(key)) => format!(
            "••••{}",
            key.chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>()
        ),
        _ => "Not configured".into(),
    }
}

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

pub(crate) fn write_private_result(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    // Explicit output path; never overwrite a symlink or existing user file.
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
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
