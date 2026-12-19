use anyhow::{Context, Result, bail};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

pub struct Workspace {
    pub root: PathBuf,
    pub full_access: bool,
}
impl Workspace {
    pub fn new(root: PathBuf, full_access: bool) -> Self {
        Self { root, full_access }
    }
    pub fn resolve(&self, value: &str, write: bool) -> Result<PathBuf> {
        let input = Path::new(value);
        if input
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            bail!("parent traversal is forbidden");
        }
        let path = if input.is_absolute() {
            input.to_owned()
        } else {
            self.root.join(input)
        };
        if !self.full_access && !path.starts_with(&self.root) {
            bail!("path is outside workspace");
        }
        let base = if self.full_access {
            Path::new("/")
        } else {
            &self.root
        };
        let mut resolved = base.to_owned();
        for c in path.strip_prefix(base)?.components() {
            if let Component::Normal(part) = c {
                resolved.push(part);
                if let Ok(meta) = fs::symlink_metadata(&resolved) {
                    if meta.file_type().is_symlink() {
                        bail!("symlink paths are forbidden: {}", resolved.display());
                    }
                    #[cfg(unix)]
                    if write && meta.is_file() {
                        use std::os::unix::fs::MetadataExt;
                        if meta.nlink() > 1 {
                            bail!("refusing write to hard-linked file");
                        }
                    }
                }
            }
        }
        if write {
            if resolved == self.root {
                bail!("cannot replace workspace root");
            }
            if let Ok(relative) = resolved.strip_prefix(&self.root)
                && relative.components().any(|c| matches!(c, Component::Normal(s) if s == ".git" || s == ".codex" || s.to_string_lossy().starts_with(".reca-bs-"))) {
                bail!("agent metadata is protected");
            }
        }
        Ok(resolved)
    }
    pub fn read(&self, path: &str) -> Result<(PathBuf, String)> {
        let path = self.resolve(path, false)?;
        let meta = fs::metadata(&path).with_context(|| format!("reading {}", path.display()))?;
        if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
            bail!("read requires a text file under 2 MiB; use search for larger files");
        }
        let text = fs::read_to_string(&path)?;
        Ok((path, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_escape_and_protected_metadata() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let w = Workspace::new(root.clone(), false);
        assert!(w.resolve("../secret", false).is_err());
        assert!(w.resolve("/etc/passwd", false).is_err());
        assert!(w.resolve(".git/config", true).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", root.join("escape")).unwrap();
            assert!(w.resolve("escape/passwd", false).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
