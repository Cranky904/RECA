//! Private, atomic session checkpoints. Invocation permissions are deliberately absent.
use super::{cli::Backend, config::Config};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_SESSIONS: usize = 200;
const MAX_STORAGE: u64 = 64 * 1024 * 1024;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub version: u8,
    pub id: Uuid,
    pub workspace: PathBuf,
    pub backend: Backend,
    pub model: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub title: String,
    pub thread_id: Option<String>,
    pub messages: Vec<Value>,
    #[serde(default)]
    pub prompts: Vec<String>,
    pub usage: Value,
    pub compactions: u32,
    #[serde(default)]
    pub renderer_context: super::stats::Tracker,
    pub last_compact_messages: usize,
    pub status: String,
    #[serde(default)]
    pub computer_log: Vec<Value>,
    /// Protocol capability only; never a persisted permission grant.
    #[serde(default)]
    pub computer_tools_registered: bool,
}
impl Session {
    pub fn new(config: &Config) -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            version: 1,
            id: Uuid::new_v4(),
            workspace: config.workspace.clone(),
            backend: config.backend,
            model: config.model.clone(),
            created_at: now.clone(),
            updated_at: now,
            title: "New session".into(),
            thread_id: None,
            messages: vec![],
            prompts: vec![],
            usage: Value::Null,
            compactions: 0,
            renderer_context: super::stats::Tracker::default(),
            last_compact_messages: 0,
            status: "ready".into(),
            computer_log: vec![],
            computer_tools_registered: false,
        }
    }
    pub fn title_from(&mut self, task: &str) {
        if self.title == "New session" && !task.trim().is_empty() {
            self.title = task
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(64)
                .collect();
        }
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Binding {
    workspace: PathBuf,
    epoch: String,
    active: Option<Uuid>,
}
pub struct Store {
    root: PathBuf,
    binding: PathBuf,
}
pub struct Lock(File);
impl Drop for Lock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe {
                libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}
fn private_open(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        bail!("session state requires regular files");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.nlink() != 1 {
            bail!("refusing hard-linked session state");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}
fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        bail!("session directory is a symlink: {}", path.display())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
fn lock(path: &Path) -> Result<Lock> {
    let file = private_open(path)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("session is already running in another RECA-BS process")
        }
    }
    Ok(Lock(file))
}
fn atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() as u64 > MAX_FILE {
        bail!("session checkpoint exceeds 16 MiB; compact the context")
    }
    let temp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = (|| {
        let mut file = private_open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        bail!("invalid session file")
    };
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        bail!("session exceeds size limit");
    }
    Ok(serde_json::from_slice(&bytes)?)
}
pub fn terminal_identity() -> String {
    if let Ok(id) = std::env::var("RECA_BS_TERMINAL_ID")
        && !id.is_empty()
    {
        return format!("integration:{id}");
    }
    #[cfg(target_os = "linux")]
    {
        // /proc start time distinguishes a restarted shell even if its PID/PTY is reused.
        let mut pid = unsafe { libc::getppid() };
        let mut identity = String::new();
        for _ in 0..12 {
            let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
                break;
            };
            let Some(end) = stat.rfind(')') else { break };
            let fields = stat[end + 2..].split_whitespace().collect::<Vec<_>>();
            if fields.len() < 20 {
                break;
            }
            let name = &stat[stat.find('(').unwrap_or(0) + 1..end];
            identity = format!("process:{pid}:{}:{}", fields[19], fields[4]);
            if matches!(name, "bash" | "fish" | "zsh" | "dash" | "sh") {
                return identity;
            }
            pid = fields[1].parse().unwrap_or(0);
            if pid <= 1 {
                break;
            }
        }
        // No identifiable shell: do not risk sharing a daemon's/init's session
        // across unrelated terminals. Integration provides identity on other OSes.
        let _ = identity;
    }
    format!("invocation:{}", Uuid::new_v4())
}
impl Store {
    pub fn open() -> Result<Self> {
        let base = dirs::data_local_dir()
            .context("no data directory")?
            .join("reca");
        private_dir(&base)?;
        let root = base.join("bs");
        Self::at(root, &terminal_identity())
    }
    pub(super) fn at(root: PathBuf, identity: &str) -> Result<Self> {
        private_dir(&root)?;
        private_dir(&root.join("sessions"))?;
        private_dir(&root.join("terminals"))?;
        private_dir(&root.join("locks"))?;
        let key = format!("{:x}", Sha256::digest(identity.as_bytes()));
        let binding = root.join("terminals").join(format!("{key}.json"));
        Ok(Self { root, binding })
    }
    pub fn terminal_lock(&self) -> Result<Lock> {
        self.binding_lock(&self.binding)
    }
    fn binding_lock(&self, path: &Path) -> Result<Lock> {
        // A bounded bank avoids infinitely accumulating lock files. Hash
        // collisions conservatively reject concurrent use, never share context.
        let key = path
            .file_stem()
            .context("invalid terminal identity")?
            .to_string_lossy();
        if key.len() != 64 || !key.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("invalid terminal binding filename");
        }
        lock(
            &self
                .root
                .join("locks")
                .join(format!("terminal-{}.lock", &key[..3])),
        )
    }
    pub fn session_lock(&self, id: Uuid) -> Result<Lock> {
        lock(
            &self
                .root
                .join("locks")
                .join(format!("session-{}.lock", id.as_u128() % 4096)),
        )
    }
    fn path(&self, id: Uuid) -> PathBuf {
        self.root.join("sessions").join(format!("{id}.json"))
    }
    pub fn load(&self, id: Uuid) -> Result<Session> {
        let session: Session =
            read(&self.path(id)).with_context(|| format!("session {id} could not be read"))?;
        if session.version != 1 || session.id != id {
            bail!("session {id} has incompatible or inconsistent metadata");
        }
        Ok(session)
    }
    pub fn contains(&self, id: Uuid) -> bool {
        fs::symlink_metadata(self.path(id)).is_ok()
    }
    pub fn list(&self) -> Result<Vec<Session>> {
        let mut sessions = Vec::new();
        for entry in fs::read_dir(self.root.join("sessions"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                match read::<Session>(&path) {
                    Ok(s)
                        if s.version == 1
                            && path
                                .file_stem()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n == s.id.to_string()) =>
                    {
                        sessions.push(s)
                    }
                    Ok(_) => eprintln!("reca-bs: skipping unsupported session {}", path.display()),
                    Err(e) => {
                        eprintln!("reca-bs: skipping corrupt session {}: {e}", path.display())
                    }
                }
            }
        }
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.id.cmp(&a.id)));
        Ok(sessions)
    }
    pub fn active(&self, config: &Config) -> Result<Option<Session>> {
        let epoch = std::env::var("RECA_BS_DIRECTORY_EPOCH").unwrap_or_default();
        let old = read::<Binding>(&self.binding).unwrap_or_default();
        if old.workspace != config.workspace || old.epoch != epoch {
            self.bind(&config.workspace, None)?;
            return Ok(None);
        }
        let Some(id) = old.active else {
            return Ok(None);
        };
        let session = match self.load(id) {
            Ok(s) if s.version == 1 => s,
            Ok(_) => {
                eprintln!("reca-bs: active session has incompatible metadata; starting fresh");
                return Ok(None);
            }
            Err(error) => {
                eprintln!(
                    "reca-bs: active context unavailable ({error:#}); starting fresh, no context restored"
                );
                return Ok(None);
            }
        };
        Ok(Some(session))
    }
    pub fn bind(&self, workspace: &Path, active: Option<Uuid>) -> Result<()> {
        atomic(
            &self.binding,
            &Binding {
                workspace: workspace.into(),
                epoch: std::env::var("RECA_BS_DIRECTORY_EPOCH").unwrap_or_default(),
                active,
            },
        )
    }
    pub fn notify(&self, workspace: &Path) -> Result<()> {
        let old = read::<Binding>(&self.binding).unwrap_or_default();
        if old.workspace != workspace {
            self.bind(workspace, None)?
        }
        Ok(())
    }
    pub fn save(&self, session: &Session) -> Result<()> {
        atomic(&self.path(session.id), session)
    }
    pub fn prune(&self, active: Uuid) -> Result<()> {
        let _guard = lock(&self.root.join("prune.lock"))?;
        // Count corrupt JSON too: corruption must not bypass retention bounds.
        let mut files = fs::read_dir(self.root.join("sessions"))?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let path = e.path();
                let id = Uuid::parse_str(path.file_stem()?.to_str()?).ok()?;
                if path.extension()? != "json" {
                    return None;
                }
                let meta = fs::symlink_metadata(&path).ok()?;
                Some((meta.modified().ok(), path, id, meta.len()))
            })
            .collect::<Vec<_>>();
        files.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut bytes = 0;
        for (index, (_, path, id, size)) in files.into_iter().enumerate() {
            bytes += size;
            if (index >= MAX_SESSIONS || bytes > MAX_STORAGE)
                && id != active
                && let Ok(_lock) = self.session_lock(id)
            {
                fs::remove_file(path)?;
            }
        }
        let mut terminals = fs::read_dir(self.root.join("terminals"))?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let path = e.path();
                if path.extension()? != "json" || path.file_stem()?.len() != 64 {
                    return None;
                }
                let meta = fs::symlink_metadata(&path).ok()?;
                Some((meta.modified().ok(), path, meta.len()))
            })
            .collect::<Vec<_>>();
        terminals.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut bytes = 0;
        for (index, (_, path, size)) in terminals.into_iter().enumerate() {
            bytes += size;
            if (index >= 512 || bytes > 1024 * 1024)
                && path != self.binding
                && let Ok(_guard) = self.binding_lock(&path)
            {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}
pub fn listing(sessions: &[Session]) -> String {
    listing_from(sessions, 0)
}
pub fn listing_from(sessions: &[Session], start: usize) -> String {
    sessions
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let age = chrono::DateTime::parse_from_rfc3339(&s.updated_at)
                .map(|time| (Utc::now() - time.with_timezone(&Utc)).num_minutes().max(0))
                .unwrap_or(0);
            format!(
                "{}. {}\n   {} · {}m ago · {:?} · {} · {}",
                start + i + 1,
                super::render::safe_text(&s.title),
                super::render::safe_text(&s.workspace.to_string_lossy()),
                age,
                s.backend,
                super::render::safe_text(s.model.as_deref().unwrap_or("provider default")),
                s.id
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
