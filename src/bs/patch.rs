//! Optimistic, contextual multi-file transactions. No line-number writes.
use super::workspace::Workspace;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Write, path::PathBuf};

pub fn revision(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Edit {
        path: String,
        expected_revision: String,
        replacements: Vec<Replacement>,
    },
    Create {
        path: String,
        content: String,
    },
    Delete {
        path: String,
        expected_revision: String,
    },
    Rename {
        path: String,
        to: String,
        expected_revision: String,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub old: String,
    pub new: String,
}
struct Change {
    path: PathBuf,
    before: Option<String>,
    after: Option<String>,
    permissions: Option<fs::Permissions>,
}
fn snapshot(w: &Workspace, path: &str) -> Result<Change> {
    let path = w.resolve(path, true)?;
    let before = if path.exists() {
        Some(w.read(path.to_str().context("non-UTF8 path")?)?.1)
    } else {
        None
    };
    let permissions = fs::metadata(&path).ok().map(|m| m.permissions());
    Ok(Change {
        path,
        after: before.clone(),
        before,
        permissions,
    })
}
fn check_revision(change: &Change, expected: &str) -> Result<()> {
    let before = change.before.as_deref().context("file does not exist")?;
    if revision(before) != expected {
        bail!(
            "stale edit for {}; reread the relevant context and retry",
            change.path.display()
        );
    }
    Ok(())
}
pub fn apply(w: &Workspace, operations: Vec<Operation>, preview: bool) -> Result<Value> {
    if operations.is_empty() || operations.len() > 64 {
        bail!("patch must contain 1–64 operations");
    }
    let mut changes = BTreeMap::new();
    for op in operations {
        let path = match &op {
            Operation::Edit { path, .. }
            | Operation::Create { path, .. }
            | Operation::Delete { path, .. }
            | Operation::Rename { path, .. } => path,
        };
        let mut change = snapshot(w, path)?;
        if changes.contains_key(&change.path) {
            bail!("duplicate patch path; combine replacements into one edit");
        }
        match op {
            Operation::Edit {
                expected_revision,
                replacements,
                ..
            } => {
                check_revision(&change, &expected_revision)?;
                if replacements.is_empty() || replacements.len() > 128 {
                    bail!("edit must contain 1–128 replacements");
                }
                let text = change.after.as_mut().unwrap();
                for replacement in replacements {
                    if replacement.old.is_empty() || text.matches(&replacement.old).count() != 1 {
                        bail!(
                            "context conflict in {}: old text must match exactly once; no files changed",
                            change.path.display()
                        );
                    }
                    *text = text.replacen(&replacement.old, &replacement.new, 1);
                }
            }
            Operation::Create { content, .. } => {
                if change.before.is_some() {
                    bail!("create would overwrite an existing file");
                }
                change.after = Some(content);
            }
            Operation::Delete {
                expected_revision, ..
            } => {
                check_revision(&change, &expected_revision)?;
                change.after = None;
            }
            Operation::Rename {
                expected_revision,
                to,
                ..
            } => {
                check_revision(&change, &expected_revision)?;
                let mut target = snapshot(w, &to)?;
                if target.before.is_some()
                    || target.path == change.path
                    || changes.contains_key(&target.path)
                {
                    bail!("rename destination exists or conflicts");
                }
                target.after = change.after.take();
                target.permissions = change.permissions.clone();
                changes.insert(target.path.clone(), target);
            }
        }
        if change
            .after
            .as_ref()
            .is_some_and(|s| s.len() > 2 * 1024 * 1024)
        {
            bail!("patch output exceeds 2 MiB per file");
        }
        changes.insert(change.path.clone(), change);
        let bytes: usize = changes
            .values()
            .map(|c| {
                c.before.as_ref().map_or(0, String::len) + c.after.as_ref().map_or(0, String::len)
            })
            .sum();
        if bytes > 16 * 1024 * 1024 {
            bail!("patch transaction exceeds 16 MiB; split into smaller related batches");
        }
    }
    let output = json!({"preview":preview,"files":changes.values().map(|c| json!({"path":c.path,"before_revision":c.before.as_deref().map(revision),"revision":c.after.as_deref().map(revision),"diff":diff(c.before.as_deref().unwrap_or(""),c.after.as_deref().unwrap_or(""))})).collect::<Vec<_>>()});
    if preview {
        return Ok(output);
    }
    commit(w, changes.into_values().collect())?;
    Ok(output)
}
fn unchanged(w: &Workspace, change: &Change, expected: &Option<String>) -> Result<()> {
    w.resolve(change.path.to_str().context("non-UTF8 path")?, true)?;
    let actual = if change.path.exists() {
        Some(fs::read_to_string(&change.path)?)
    } else {
        None
    };
    if &actual != expected {
        bail!("concurrent edit at {}", change.path.display());
    }
    Ok(())
}
fn install(
    w: &Workspace,
    change: &Change,
    text: &Option<String>,
    expected: &Option<String>,
) -> Result<()> {
    if let Some(text) = text {
        let parent = change.path.parent().context("missing parent")?;
        // Require explicit creation of directories; don't hide side effects in a patch.
        if !parent.is_dir() {
            bail!(
                "parent does not exist: {}; create it first",
                parent.display()
            );
        }
        let tmp = parent.join(format!(".reca-bs-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| {
            let mut opts = fs::OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp)?;
            file.write_all(text.as_bytes())?;
            if let Some(mode) = &change.permissions {
                file.set_permissions(mode.clone())?;
            }
            file.sync_all()?;
            // Recheck after staging/fsync, immediately before the replacement.
            unchanged(w, change, expected)?;
            if expected.is_none() {
                // Atomic no-clobber creation: a racing user-created file wins.
                fs::hard_link(&tmp, &change.path)?;
            } else {
                fs::rename(&tmp, &change.path)?;
            }
            Ok(())
        })();
        let _ = fs::remove_file(tmp);
        result
    } else {
        unchanged(w, change, expected)?;
        fs::remove_file(&change.path)?;
        Ok(())
    }
}
fn commit(w: &Workspace, changes: Vec<Change>) -> Result<()> {
    for change in &changes {
        unchanged(w, change, &change.before)?;
        if !change.path.parent().is_some_and(|p| p.is_dir()) {
            bail!("parent directory missing; no files changed");
        }
    }
    // Private preimages retained only if recovery is necessary. Do not use Git reset/stash.
    let backup = w
        .root
        .join(format!(".reca-bs-recovery-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&backup)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&backup, fs::Permissions::from_mode(0o700))?;
    }
    let saved = (|| -> Result<()> {
        let mut manifest = Vec::new();
        for (i, change) in changes.iter().enumerate() {
            if let Some(text) = &change.before {
                fs::write(backup.join(format!("{i}.before")), text)?;
            }
            manifest.push(json!({"path":change.path,"preimage":change.before.as_ref().map(|_|format!("{i}.before")),"after_revision":change.after.as_deref().map(revision)}));
        }
        fs::write(
            backup.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest)?,
        )?;
        Ok(())
    })();
    if let Err(error) = saved {
        let _ = fs::remove_dir_all(&backup);
        return Err(error);
    }
    let mut applied = 0;
    let outcome = (|| -> Result<()> {
        for change in &changes {
            unchanged(w, change, &change.before)?;
            install(w, change, &change.after, &change.before)?;
            applied += 1;
        }
        Ok(())
    })();
    if let Err(error) = outcome {
        let mut recovered = true;
        for change in changes[..applied].iter().rev() {
            // Never overwrite a user change made after our commit.
            if unchanged(w, change, &change.after)
                .and_then(|_| install(w, change, &change.before, &change.after))
                .is_err()
            {
                recovered = false;
            }
        }
        if recovered {
            let _ = fs::remove_dir_all(&backup);
            bail!("patch rolled back: {error:#}");
        }
        bail!(
            "patch conflict during recovery: {error:#}; preimages and manifest retained at {}",
            backup.display()
        );
    }
    fs::remove_dir_all(backup)?;
    Ok(())
}
fn diff(before: &str, after: &str) -> String {
    let a: Vec<_> = before.lines().collect();
    let b: Vec<_> = after.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut result = String::new();
    for line in a[prefix.saturating_sub(2)..prefix].iter() {
        result.push_str(&format!(" {line}\n"));
    }
    for line in &a[prefix..a.len() - suffix] {
        result.push_str(&format!("-{line}\n"));
    }
    for line in &b[prefix..b.len() - suffix] {
        result.push_str(&format!("+{line}\n"));
    }
    super::render::truncate(&result, 8000)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transaction_stale_ambiguous_preview_and_rename() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a"), "user change\nold\n").unwrap();
        fs::write(root.join("b"), "duplicate duplicate").unwrap();
        let w = Workspace::new(root.clone(), false);
        let ops = || {
            vec![
                Operation::Edit {
                    path: "a".into(),
                    expected_revision: revision("user change\nold\n"),
                    replacements: vec![Replacement {
                        old: "old".into(),
                        new: "new".into(),
                    }],
                },
                Operation::Edit {
                    path: "b".into(),
                    expected_revision: revision("duplicate duplicate"),
                    replacements: vec![Replacement {
                        old: "duplicate".into(),
                        new: "new".into(),
                    }],
                },
            ]
        };
        assert!(apply(&w, ops(), false).is_err());
        assert_eq!(
            fs::read_to_string(root.join("a")).unwrap(),
            "user change\nold\n"
        );
        let edit = || {
            vec![Operation::Edit {
                path: "a".into(),
                expected_revision: revision("user change\nold\n"),
                replacements: vec![Replacement {
                    old: "old".into(),
                    new: "new".into(),
                }],
            }]
        };
        apply(&w, edit(), true).unwrap();
        assert!(fs::read_to_string(root.join("a")).unwrap().contains("old"));
        apply(&w, edit(), false).unwrap();
        assert!(apply(&w, edit(), false).is_err());
        apply(
            &w,
            vec![Operation::Rename {
                path: "a".into(),
                to: "renamed".into(),
                expected_revision: revision("user change\nnew\n"),
            }],
            false,
        )
        .unwrap();
        assert!(!root.join("a").exists());
        assert_eq!(
            fs::read_to_string(root.join("renamed")).unwrap(),
            "user change\nnew\n"
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn preflight_prevents_partial_commit() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let w = Workspace::new(root.clone(), false);
        assert!(
            apply(
                &w,
                vec![
                    Operation::Create {
                        path: "a".into(),
                        content: "yes".into()
                    },
                    Operation::Create {
                        path: "missing/b".into(),
                        content: "no".into()
                    }
                ],
                false
            )
            .is_err()
        );
        assert!(!root.join("a").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
