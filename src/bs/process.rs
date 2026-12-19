use super::{Event, Events, emit};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};

const OUTPUT_LIMIT: usize = 16 * 1024;
// Own the whole process group, including descendants holding pipe descriptors.
pub struct ManagedChild {
    pub child: Child,
    pgid: Option<u32>,
}
impl ManagedChild {
    pub fn spawn(command: &mut Command) -> Result<Self> {
        command.stdin(Stdio::null());
        Self::spawn_inner(command)
    }
    fn spawn_inner(command: &mut Command) -> Result<Self> {
        command
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        command.process_group(0);
        let child = command.spawn().context("starting process")?;
        let pgid = child.id();
        Ok(Self { child, pgid })
    }
    pub async fn stop(&mut self) {
        self.kill_group();
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
    fn kill_group(&self) {
        #[cfg(unix)]
        if let Some(id) = self.pgid {
            unsafe {
                libc::kill(-(id as i32), libc::SIGKILL);
            }
        }
    }
}
impl Drop for ManagedChild {
    fn drop(&mut self) {
        self.kill_group();
        let _ = self.child.start_kill();
    }
}

#[derive(Debug, Serialize)]
pub struct CommandResult {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}
struct Capture {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
}

/// Pipe reads are byte chunks, not UTF-8 boundaries. Keep only the unfinished
/// code point; this affects display transport, never the captured tool result.
#[derive(Default)]
struct DisplayText(Vec<u8>);
impl DisplayText {
    fn push(&mut self, bytes: &[u8], eof: bool) -> String {
        self.0.extend_from_slice(bytes);
        let mut output = String::new();
        loop {
            match std::str::from_utf8(&self.0) {
                Ok(text) => {
                    output.push_str(text);
                    self.0.clear();
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    output.push_str(std::str::from_utf8(&self.0[..valid]).unwrap());
                    self.0.drain(..valid);
                    if let Some(invalid) = error.error_len() {
                        output.push('\u{fffd}');
                        self.0.drain(..invalid);
                    } else {
                        if eof {
                            output.push_str(&String::from_utf8_lossy(&self.0));
                            self.0.clear();
                        }
                        break;
                    }
                }
            }
        }
        output
    }
}
impl Capture {
    fn new() -> Self {
        Self {
            head: Vec::new(),
            tail: Vec::new(),
            total: 0,
        }
    }
    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        let take = (OUTPUT_LIMIT / 2 - self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..take]);
        self.tail.extend_from_slice(&bytes[take..]);
        if self.tail.len() > OUTPUT_LIMIT / 2 {
            self.tail.drain(..self.tail.len() - OUTPUT_LIMIT / 2);
        }
    }
    fn text(&self) -> String {
        let marker = if self.total > OUTPUT_LIMIT {
            "\n… output truncated (head and tail retained) …\n"
        } else {
            ""
        };
        format!(
            "{}{}{}",
            String::from_utf8_lossy(&self.head),
            marker,
            String::from_utf8_lossy(&self.tail)
        )
    }
}

pub async fn run(mut command: Command, timeout: u64, tx: Option<&Events>) -> Result<CommandResult> {
    let mut managed = ManagedChild::spawn(&mut command)?;
    let mut stdout = managed.child.stdout.take().context("stdout unavailable")?;
    let mut stderr = managed.child.stderr.take().context("stderr unavailable")?;
    let mut out = Capture::new();
    let mut err = Capture::new();
    let mut a = [0; 4096];
    let mut b = [0; 4096];
    let mut out_done = false;
    let mut err_done = false;
    let mut status = None;
    let deadline = tokio::time::sleep(Duration::from_secs(timeout));
    tokio::pin!(deadline);
    let mut timed_out = false;
    let mut display_out = DisplayText::default();
    let mut display_err = DisplayText::default();
    while !(out_done && err_done && status.is_some()) {
        tokio::select! {
            read = stdout.read(&mut a), if !out_done => {
                let n = read?; out_done = n == 0; out.push(&a[..n]);
                if let Some(tx) = tx {
                    let text = display_out.push(&a[..n], out_done);
                    if !text.is_empty() { emit(tx, Event::Output(text)).await; }
                }
            }
            read = stderr.read(&mut b), if !err_done => {
                let n = read?; err_done = n == 0; err.push(&b[..n]);
                if let Some(tx) = tx {
                    let text = display_err.push(&b[..n], err_done);
                    if !text.is_empty() { emit(tx, Event::Output(text)).await; }
                }
            }
            result = managed.child.wait(), if status.is_none() => { status = Some(result?); }
            _ = &mut deadline => { timed_out = true; managed.stop().await; break; }
        }
    }
    Ok(CommandResult {
        exit_code: status.and_then(|s| s.code()),
        timed_out,
        stdout: out.text(),
        stderr: err.text(),
        truncated: out.total > OUTPUT_LIMIT || err.total > OUTPUT_LIMIT,
    })
}

pub fn shell(workspace: &Path, cwd: &Path, command: &str, full_access: bool) -> Result<Command> {
    let shell = executable("sh").context("sh must be installed")?;
    let mut cmd = if full_access {
        Command::new(&shell)
    } else {
        #[cfg(not(target_os = "linux"))]
        {
            anyhow::bail!(
                "native workspace isolation currently requires Linux and Bubblewrap; use the Codex backend"
            );
        }
        #[cfg(target_os = "linux")]
        {
            let bwrap = executable("bwrap").context(
                "native workspace isolation requires Bubblewrap (bwrap); no unsandboxed fallback",
            )?;
            let mut c = Command::new(bwrap);
            c.args([
                "--die-with-parent",
                "--unshare-all",
                "--new-session",
                "--clearenv",
            ]);
            // Runtime only. Never bind /home, /run, the host /tmp, or the host root.
            for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/nix/store"] {
                if Path::new(path).exists() {
                    c.arg("--ro-bind").arg(path).arg(path);
                }
            }
            // NixOS exposes command symlinks through the system profile.
            if Path::new("/run/current-system/sw").exists() {
                c.args([
                    "--ro-bind",
                    "/run/current-system/sw",
                    "/run/current-system/sw",
                ]);
            }
            c.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
            for path in ["/etc/ld.so.cache", "/etc/ld.so.conf", "/etc/localtime"] {
                if Path::new(path).exists() {
                    c.arg("--ro-bind").arg(path).arg(path);
                }
            }
            c.arg("--bind").arg(workspace).arg(workspace);
            // Git and Codex policy directories remain immutable.
            for name in [".git", ".codex"] {
                let path = workspace.join(name);
                if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                    anyhow::bail!(
                        "sandbox metadata mount cannot be a symlink: {}",
                        path.display()
                    );
                }
                if path.exists() {
                    c.arg("--ro-bind").arg(&path).arg(&path);
                }
            }
            c.arg("--chdir")
                .arg(cwd)
                .args(["--setenv", "HOME"])
                .arg(workspace);
            c.args(["--setenv", "PATH"]).arg(runtime_path());
            c.args([
                "--setenv",
                "TERM",
                "dumb",
                "--setenv",
                "GIT_CONFIG_NOSYSTEM",
                "1",
                "--setenv",
                "GIT_CONFIG_GLOBAL",
                "/dev/null",
            ]);
            c.arg("--").arg(&shell);
            c
        }
    };
    cmd.arg("-c").arg(command).current_dir(cwd);
    // Do not pass provider credentials or display-server sockets into commands.
    cmd.env_clear().env("TERM", "dumb");
    if full_access {
        cmd.env("PATH", std::env::var_os("PATH").unwrap_or_default());
        if let Some(home) = dirs::home_dir() {
            cmd.env("HOME", home);
        }
        for name in [
            "CARGO_HOME",
            "RUSTUP_HOME",
            "RUSTUP_TOOLCHAIN",
            "LANG",
            "LC_ALL",
            "TMPDIR",
        ] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
    } else {
        cmd.env("PATH", runtime_path()).env("HOME", workspace);
    }
    Ok(cmd)
}
pub(super) fn runtime_path() -> String {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
        .filter(|p| {
            p.starts_with("/nix/store")
                || p.starts_with("/usr")
                || p.starts_with("/bin")
                || p.starts_with("/sbin")
                || p.starts_with("/run/current-system/sw")
        })
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(":")
}
pub fn executable(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .and_then(|p| std::fs::canonicalize(p).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_utf8_survives_every_pipe_boundary() {
        let source = "árvíz 界 👩‍💻 e\u{301}\n";
        let mut decoder = DisplayText::default();
        let mut output = String::new();
        for byte in source.as_bytes() {
            output.push_str(&decoder.push(&[*byte], false));
        }
        output.push_str(&decoder.push(&[], true));
        assert_eq!(source, output);
        assert_eq!(decoder.push(&[0xff, b'a'], true), "\u{fffd}a");
    }
    #[tokio::test]
    async fn complete_output_is_streamed_without_expanding_model_capture() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(128);
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "i=0; while [ \"$i\" -lt 5000 ]; do printf abcdefgh; i=$((i+1)); done",
        ]);
        let execute = async {
            let result = run(command, 3, Some(&tx)).await.unwrap();
            drop(tx);
            result
        };
        let collect = async {
            let mut output = String::new();
            while let Some(event) = rx.recv().await {
                if let Event::Output(text) = event {
                    output.push_str(&text);
                }
            }
            output
        };
        let (result, output) = tokio::join!(execute, collect);
        assert_eq!(output, "abcdefgh".repeat(5000));
        assert!(result.truncated && result.stdout.len() < OUTPUT_LIMIT + 100);
        assert_eq!(result.exit_code, Some(0));
    }
    #[tokio::test]
    async fn output_exit_timeout_and_bounds() {
        let mut c = Command::new("sh");
        c.args(["-c", "printf hello; printf problem >&2; exit 7"]);
        let r = run(c, 3, None).await.unwrap();
        assert_eq!(r.exit_code, Some(7));
        assert_eq!(r.stdout, "hello");
        assert_eq!(r.stderr, "problem");
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 30 & wait"]);
        assert!(run(c, 1, None).await.unwrap().timed_out);
        let mut capture = Capture::new();
        capture.push(&vec![b'x'; OUTPUT_LIMIT * 10]);
        assert!(capture.text().len() < OUTPUT_LIMIT + 100);
    }
}
