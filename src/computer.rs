use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ComputerWindow {
    pub id: String,
    pub pid: u32,
    pub class: String,
    pub title: String,
    pub workspace_id: i64,
    pub workspace_name: String,
    pub monitor_id: i64,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub mapped: bool,
    pub hidden: bool,
    pub fullscreen: bool,
    pub focused: bool,
    pub launched_by_reca: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ComputerMonitor {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub focused: bool,
}

#[derive(Debug, Clone)]
struct LaunchRecord {
    id: String,
    process_group: u32,
    windows: HashSet<String>,
}

pub trait ComputerBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn list_windows(&self) -> Result<Vec<ComputerWindow>, String>;
    fn list_monitors(&self) -> Result<Vec<ComputerMonitor>, String>;
    fn focus_window(&self, window_id: &str) -> Result<(), String>;
    fn set_fullscreen(&self, window_id: &str, fullscreen: bool) -> Result<(), String>;
    fn capture_window(&self, window_id: &str) -> Result<Vec<u8>, String>;
    fn capture_monitor(&self, output: &str) -> Result<Vec<u8>, String>;
    fn move_pointer(&self, window_id: &str, x: u32, y: u32) -> Result<(i32, i32), String>;
    fn button_state(&self, window_id: &str, button: &str, down: bool) -> Result<(), String>;
    fn scroll(&self, window_id: &str, horizontal: i32, vertical: i32) -> Result<(), String>;
    fn type_text(&self, window_id: &str, text: &str) -> Result<(), String>;
    fn key_state(&self, window_id: &str, key: &str, down: bool) -> Result<String, String>;
    fn close_window(&self, window_id: &str) -> Result<(), String>;
}

struct UnavailableBackend {
    error: String,
}

impl ComputerBackend for UnavailableBackend {
    fn name(&self) -> &'static str {
        "unavailable"
    }

    fn list_windows(&self) -> Result<Vec<ComputerWindow>, String> {
        Err(self.error.clone())
    }

    fn list_monitors(&self) -> Result<Vec<ComputerMonitor>, String> {
        Err(self.error.clone())
    }

    fn focus_window(&self, _window_id: &str) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn set_fullscreen(&self, _window_id: &str, _fullscreen: bool) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn capture_window(&self, _window_id: &str) -> Result<Vec<u8>, String> {
        Err(self.error.clone())
    }

    fn capture_monitor(&self, _output: &str) -> Result<Vec<u8>, String> {
        Err(self.error.clone())
    }

    fn move_pointer(&self, _window_id: &str, _x: u32, _y: u32) -> Result<(i32, i32), String> {
        Err(self.error.clone())
    }

    fn button_state(&self, _window_id: &str, _button: &str, _down: bool) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn scroll(&self, _window_id: &str, _horizontal: i32, _vertical: i32) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn type_text(&self, _window_id: &str, _text: &str) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn key_state(&self, _window_id: &str, _key: &str, _down: bool) -> Result<String, String> {
        Err(self.error.clone())
    }

    fn close_window(&self, _window_id: &str) -> Result<(), String> {
        Err(self.error.clone())
    }
}

#[derive(Debug)]
struct CommandResult {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[String]) -> Result<CommandResult, String>;
    fn exists(&self, program: &str) -> bool;
}

struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<CommandResult, String> {
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("Could not run {program}: {error}"))?;
        Ok(CommandResult {
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    fn exists(&self, program: &str) -> bool {
        executable_in_path(program).is_some()
    }
}

pub struct HyprlandBackend {
    runner: Arc<dyn CommandRunner>,
}

impl HyprlandBackend {
    pub fn detect() -> Result<Self, String> {
        let runner: Arc<dyn CommandRunner> = Arc::new(SystemCommandRunner);
        if !runner.exists("hyprctl") {
            return Err("Computer Access currently requires Hyprland's hyprctl command".into());
        }
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
            return Err(
                "Computer Access found hyprctl, but RECA is not running inside a Hyprland session"
                    .into(),
            );
        }
        Ok(Self { runner })
    }

    fn run(
        &self,
        program: &str,
        args: impl IntoIterator<Item = String>,
    ) -> Result<Vec<u8>, String> {
        let args = args.into_iter().collect::<Vec<_>>();
        let output = self.runner.run(program, &args)?;
        if output.success {
            Ok(output.stdout)
        } else {
            let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            Err(if message.is_empty() {
                format!("{program} failed")
            } else {
                format!("{program} failed: {message}")
            })
        }
    }

    fn hyprctl(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        self.run("hyprctl", args.iter().map(|value| (*value).to_owned()))
    }

    fn window(&self, requested: &str) -> Result<ComputerWindow, String> {
        let requested = normalized_window_id(requested)?;
        self.list_windows()?
            .into_iter()
            .find(|window| window.id.eq_ignore_ascii_case(&requested))
            .ok_or_else(|| format!("Hyprland window no longer exists: {requested}"))
    }

    fn focus_and_verify(&self, window_id: &str) -> Result<ComputerWindow, String> {
        let window = self.window(window_id)?;
        self.hyprctl(&["dispatch", "focuswindow", &format!("address:{}", window.id)])?;
        let active = self.hyprctl(&["-j", "activewindow"])?;
        let active: Value = serde_json::from_slice(&active)
            .map_err(|error| format!("Invalid Hyprland active-window response: {error}"))?;
        let active_id = active["address"].as_str().unwrap_or("");
        if !active_id.eq_ignore_ascii_case(&window.id) {
            return Err(format!(
                "Hyprland did not focus the explicitly targeted window {}",
                window.id
            ));
        }
        Ok(window)
    }

    fn send_key_state(&self, window_id: &str, key: &str, state: &str) -> Result<(), String> {
        self.focus_and_verify(window_id)?;
        self.hyprctl(&[
            "dispatch",
            "sendkeystate",
            &format!(",{key},{state},address:{window_id}"),
        ])?;
        Ok(())
    }
}

impl ComputerBackend for HyprlandBackend {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn list_windows(&self) -> Result<Vec<ComputerWindow>, String> {
        let clients = self.hyprctl(&["-j", "clients"])?;
        parse_hyprland_windows(&clients)
    }

    fn list_monitors(&self) -> Result<Vec<ComputerMonitor>, String> {
        let monitors = self.hyprctl(&["-j", "monitors", "all"])?;
        parse_hyprland_monitors(&monitors)
    }

    fn focus_window(&self, window_id: &str) -> Result<(), String> {
        self.focus_and_verify(window_id).map(|_| ())
    }

    fn set_fullscreen(&self, window_id: &str, fullscreen: bool) -> Result<(), String> {
        let window = self.window(window_id)?;
        if window.fullscreen == fullscreen {
            return Ok(());
        }
        self.focus_and_verify(window_id)?;
        let state = if fullscreen { "2 2 set" } else { "0 0 set" };
        if self
            .hyprctl(&["dispatch", "fullscreenstate", state])
            .is_err()
        {
            let fallback = if fullscreen { "2 2" } else { "0 0" };
            self.hyprctl(&["dispatch", "fullscreenstate", fallback])?;
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(750) {
            if self.window(window_id)?.fullscreen == fullscreen {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(format!(
            "Hyprland did not {} window {window_id}",
            if fullscreen {
                "fullscreen"
            } else {
                "unfullscreen"
            }
        ))
    }

    fn capture_window(&self, window_id: &str) -> Result<Vec<u8>, String> {
        let window = self.window(window_id)?;
        if !window.mapped || window.hidden || window.width == 0 || window.height == 0 {
            return Err(format!(
                "Window {window_id} is not visible and cannot be captured"
            ));
        }
        if !self.runner.exists("grim") {
            return Err("Window screenshots require the grim command".into());
        }
        let geometry = format!(
            "{},{} {}x{}",
            window.x, window.y, window.width, window.height
        );
        self.run(
            "grim",
            ["-t", "png", "-g", geometry.as_str(), "-"]
                .into_iter()
                .map(str::to_owned),
        )
    }

    fn capture_monitor(&self, output: &str) -> Result<Vec<u8>, String> {
        if !self
            .list_monitors()?
            .iter()
            .any(|monitor| monitor.name == output)
        {
            return Err(format!("Unknown Hyprland output: {output}"));
        }
        if !self.runner.exists("grim") {
            return Err("Screen screenshots require the grim command".into());
        }
        self.run(
            "grim",
            ["-t", "png", "-o", output, "-"]
                .into_iter()
                .map(str::to_owned),
        )
    }

    fn move_pointer(&self, window_id: &str, x: u32, y: u32) -> Result<(i32, i32), String> {
        let window = self.focus_and_verify(window_id)?;
        if x >= window.width || y >= window.height {
            return Err(format!(
                "Pointer coordinates ({x}, {y}) are outside window {window_id} ({}×{})",
                window.width, window.height
            ));
        }
        let absolute_x = window
            .x
            .checked_add(i32::try_from(x).map_err(|_| "Pointer x coordinate is too large")?)
            .ok_or("Pointer x coordinate overflow")?;
        let absolute_y = window
            .y
            .checked_add(i32::try_from(y).map_err(|_| "Pointer y coordinate is too large")?)
            .ok_or("Pointer y coordinate overflow")?;
        self.hyprctl(&[
            "dispatch",
            "movecursor",
            &format!("{absolute_x} {absolute_y}"),
        ])?;
        Ok((absolute_x, absolute_y))
    }

    fn button_state(&self, window_id: &str, button: &str, down: bool) -> Result<(), String> {
        let button = mouse_button_code(button)?;
        self.send_key_state(window_id, button, if down { "down" } else { "up" })
    }

    fn scroll(&self, window_id: &str, horizontal: i32, vertical: i32) -> Result<(), String> {
        if horizontal == 0 && vertical == 0 {
            return Err("Scroll requires a non-zero horizontal or vertical amount".into());
        }
        self.focus_and_verify(window_id)?;
        if !self.runner.exists("ydotool") {
            return Err(
                "Wayland scrolling requires ydotool with its ydotoold service running".into(),
            );
        }
        self.run(
            "ydotool",
            [
                "mousemove".to_owned(),
                "--wheel".to_owned(),
                "--".to_owned(),
                horizontal.to_string(),
                vertical.to_string(),
            ],
        )?;
        Ok(())
    }

    fn type_text(&self, window_id: &str, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Err("text cannot be empty".into());
        }
        let native = text
            .chars()
            .map(character_shortcut)
            .collect::<Option<Vec<_>>>();
        if let Some(native) = native {
            for (modifiers, key) in native {
                let shifted = modifiers == "SHIFT";
                if shifted {
                    self.send_key_state(window_id, "SHIFT_L", "down")?;
                }
                let pressed = self.send_key_state(window_id, key, "down");
                let released = pressed.and_then(|()| self.send_key_state(window_id, key, "up"));
                let shift_released = if shifted {
                    self.send_key_state(window_id, "SHIFT_L", "up")
                } else {
                    Ok(())
                };
                released.and(shift_released)?;
            }
            return Ok(());
        }
        self.focus_and_verify(window_id)?;
        if self.runner.exists("wtype") {
            self.run("wtype", ["--".to_owned(), text.to_owned()])?;
        } else if self.runner.exists("ydotool") {
            self.run(
                "ydotool",
                ["type".to_owned(), "--".to_owned(), text.to_owned()],
            )?;
        } else {
            return Err(
                "Typing non-ASCII text requires wtype or ydotool in this Wayland session".into(),
            );
        }
        Ok(())
    }

    fn key_state(&self, window_id: &str, key: &str, down: bool) -> Result<String, String> {
        let key = normalized_key(key)?;
        self.send_key_state(window_id, &key, if down { "down" } else { "up" })?;
        Ok(key)
    }

    fn close_window(&self, window_id: &str) -> Result<(), String> {
        let window = self.window(window_id)?;
        self.hyprctl(&["dispatch", "closewindow", &format!("address:{}", window.id)])?;
        Ok(())
    }
}

pub struct ComputerSession {
    backend: Box<dyn ComputerBackend>,
    cancelled: Arc<AtomicBool>,
    launches: Vec<LaunchRecord>,
    held_keys: Vec<(String, String)>,
    held_buttons: Vec<(String, String)>,
}

impl ComputerSession {
    pub fn detect() -> Self {
        let backend: Box<dyn ComputerBackend> = match HyprlandBackend::detect() {
            Ok(backend) => Box::new(backend),
            Err(error) => Box::new(UnavailableBackend { error }),
        };
        Self {
            backend,
            cancelled: Arc::new(AtomicBool::new(false)),
            launches: Vec::new(),
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_backend(backend: Box<dyn ComputerBackend>) -> Self {
        Self {
            backend,
            cancelled: Arc::new(AtomicBool::new(false)),
            launches: Vec::new(),
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn test_session() -> Self {
        Self::with_backend(Box::new(UnavailableBackend {
            error: "test backend".into(),
        }))
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    pub fn cancellation_flag(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    pub fn ensure_active(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::SeqCst) {
            Err("Computer control was cancelled by the user".into())
        } else {
            Ok(())
        }
    }

    pub fn list_windows(&mut self) -> Result<Vec<ComputerWindow>, String> {
        self.ensure_active()?;
        let mut windows = self.backend.list_windows()?;
        for window in &mut windows {
            if let Some(launch) = self.launch_for_window(window) {
                window.launched_by_reca = true;
                window.launch_id = Some(launch.id.clone());
            }
        }
        Ok(windows)
    }

    pub fn list_monitors(&self) -> Result<Vec<ComputerMonitor>, String> {
        self.ensure_active()?;
        self.backend.list_monitors()
    }

    pub fn focus(&self, window_id: &str) -> Result<(), String> {
        self.ensure_active()?;
        self.backend.focus_window(&normalized_window_id(window_id)?)
    }

    pub fn set_fullscreen(&self, window_id: &str, fullscreen: bool) -> Result<(), String> {
        self.ensure_active()?;
        self.backend
            .set_fullscreen(&normalized_window_id(window_id)?, fullscreen)
    }

    pub fn capture_window(&self, window_id: &str) -> Result<Vec<u8>, String> {
        self.ensure_active()?;
        self.backend
            .capture_window(&normalized_window_id(window_id)?)
    }

    pub fn capture_monitor(&self, output: &str) -> Result<Vec<u8>, String> {
        self.ensure_active()?;
        if output.trim().is_empty() {
            return Err("output is required for a screen screenshot".into());
        }
        self.backend.capture_monitor(output)
    }

    pub fn move_pointer(&self, window_id: &str, x: u32, y: u32) -> Result<(i32, i32), String> {
        self.ensure_active()?;
        self.backend
            .move_pointer(&normalized_window_id(window_id)?, x, y)
    }

    pub fn click(&mut self, window_id: &str, button: &str) -> Result<(), String> {
        self.button(window_id, button, true)?;
        self.button(window_id, button, false)
    }

    pub fn button(&mut self, window_id: &str, button: &str, down: bool) -> Result<(), String> {
        self.ensure_active()?;
        let window_id = normalized_window_id(window_id)?;
        let button = normalized_mouse_button(button)?;
        self.backend.button_state(&window_id, &button, down)?;
        if down {
            if !self
                .held_buttons
                .iter()
                .any(|held| held == &(window_id.clone(), button.clone()))
            {
                self.held_buttons.push((window_id, button));
            }
        } else {
            self.held_buttons
                .retain(|held| held != &(window_id.clone(), button.clone()));
        }
        Ok(())
    }

    pub fn scroll(&self, window_id: &str, horizontal: i32, vertical: i32) -> Result<(), String> {
        self.ensure_active()?;
        self.backend.scroll(
            &normalized_window_id(window_id)?,
            horizontal.clamp(-100, 100),
            vertical.clamp(-100, 100),
        )
    }

    pub fn type_text(&self, window_id: &str, text: &str) -> Result<(), String> {
        self.ensure_active()?;
        self.backend
            .type_text(&normalized_window_id(window_id)?, text)
    }

    pub fn keys(&mut self, window_id: &str, keys: &[String], action: &str) -> Result<(), String> {
        self.ensure_active()?;
        if keys.is_empty() {
            return Err("keys must contain at least one key".into());
        }
        if keys.len() > 16 {
            return Err("At most 16 simultaneous keys are allowed".into());
        }
        let window_id = normalized_window_id(window_id)?;
        match action {
            "down" => {
                for key in keys {
                    self.ensure_active()?;
                    let normalized = self.backend.key_state(&window_id, key, true)?;
                    if !self
                        .held_keys
                        .iter()
                        .any(|held| held == &(window_id.clone(), normalized.clone()))
                    {
                        self.held_keys.push((window_id.clone(), normalized));
                    }
                }
            }
            "up" => {
                for key in keys.iter().rev() {
                    self.ensure_active()?;
                    let normalized = self.backend.key_state(&window_id, key, false)?;
                    self.held_keys
                        .retain(|held| held != &(window_id.clone(), normalized.clone()));
                }
            }
            "press" => {
                for key in keys {
                    self.ensure_active()?;
                    let normalized = self.backend.key_state(&window_id, key, true)?;
                    self.held_keys.push((window_id.clone(), normalized));
                }
                for key in keys.iter().rev() {
                    self.ensure_active()?;
                    let normalized = self.backend.key_state(&window_id, key, false)?;
                    self.held_keys
                        .retain(|held| held != &(window_id.clone(), normalized.clone()));
                }
            }
            _ => return Err("action must be press, down, or up".into()),
        }
        Ok(())
    }

    pub fn close(&mut self, window_id: &str) -> Result<(), String> {
        self.ensure_active()?;
        let window_id = normalized_window_id(window_id)?;
        let window = self
            .list_windows()?
            .into_iter()
            .find(|window| window.id.eq_ignore_ascii_case(&window_id))
            .ok_or_else(|| format!("Window no longer exists: {window_id}"))?;
        if !window.launched_by_reca {
            return Err(
                "RECA may close only an explicitly targeted window launched by this Work session"
                    .into(),
            );
        }
        self.release_for_window(&window_id);
        self.backend.close_window(&window_id)
    }

    pub fn launch(
        &mut self,
        command: &str,
        cwd: &Path,
        timeout: Duration,
        expected_class: Option<&str>,
        expected_title: Option<&str>,
    ) -> Result<(String, ComputerWindow), String> {
        self.ensure_active()?;
        if command.trim().is_empty() {
            return Err("command cannot be empty".into());
        }
        let before = self
            .backend
            .list_windows()?
            .into_iter()
            .map(|window| window.id)
            .collect::<HashSet<_>>();
        let mut process = Command::new("sh");
        process
            .arg("-c")
            .arg(command)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let mut child = process
            .spawn()
            .map_err(|error| format!("Could not launch GUI command: {error}"))?;
        let pid = child.id();
        let launch_id = format!("launch-{pid}");
        self.launches.push(LaunchRecord {
            id: launch_id.clone(),
            process_group: pid,
            windows: HashSet::new(),
        });
        let started = Instant::now();
        let mut ambiguous = Vec::new();
        while started.elapsed() < timeout {
            if self.cancelled.load(Ordering::SeqCst) {
                reap_child(child);
                return Err("Computer control was cancelled while waiting for the window".into());
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|error| format!("Could not inspect launched GUI process: {error}"))?
                && !status.success()
            {
                return Err(format!(
                    "GUI command exited before opening a window with status {status}"
                ));
            }
            let windows = self.backend.list_windows()?;
            let related = windows
                .iter()
                .filter(|window| process_belongs_to_group(window.pid, pid))
                .cloned()
                .collect::<Vec<_>>();
            let candidates =
                if related.is_empty() && (expected_class.is_some() || expected_title.is_some()) {
                    windows
                        .into_iter()
                        .filter(|window| !before.contains(&window.id))
                        .filter(|window| window_matches(window, expected_class, expected_title))
                        .collect::<Vec<_>>()
                } else {
                    related
                        .into_iter()
                        .filter(|window| window_matches(window, expected_class, expected_title))
                        .collect::<Vec<_>>()
                };
            if candidates.len() == 1 {
                let mut window = candidates.into_iter().next().unwrap();
                if let Some(launch) = self.launches.iter_mut().find(|item| item.id == launch_id) {
                    launch.windows.insert(window.id.clone());
                }
                self.backend.focus_window(&window.id)?;
                self.backend.set_fullscreen(&window.id, true)?;
                window.fullscreen = true;
                window.focused = true;
                window.launched_by_reca = true;
                window.launch_id = Some(launch_id.clone());
                reap_child(child);
                return Ok((launch_id, window));
            }
            ambiguous = candidates.iter().map(|window| window.id.clone()).collect();
            std::thread::sleep(Duration::from_millis(50));
        }
        reap_child(child);
        if ambiguous.len() > 1 {
            Err(format!(
                "GUI command opened multiple matching windows ({}); retry with expected_class or expected_title",
                ambiguous.join(", ")
            ))
        } else {
            Err(format!(
                "GUI command launched as PID {pid}, but no matching Hyprland window appeared within {} seconds",
                timeout.as_secs()
            ))
        }
    }

    pub fn release_all(&mut self) {
        let keys = std::mem::take(&mut self.held_keys);
        for (window, key) in keys.into_iter().rev() {
            let _ = self.backend.key_state(&window, &key, false);
        }
        let buttons = std::mem::take(&mut self.held_buttons);
        for (window, button) in buttons.into_iter().rev() {
            let _ = self.backend.button_state(&window, &button, false);
        }
    }

    fn release_for_window(&mut self, window_id: &str) {
        let keys = std::mem::take(&mut self.held_keys);
        for (window, key) in keys {
            if window.eq_ignore_ascii_case(window_id) {
                let _ = self.backend.key_state(&window, &key, false);
            } else {
                self.held_keys.push((window, key));
            }
        }
        let buttons = std::mem::take(&mut self.held_buttons);
        for (window, button) in buttons {
            if window.eq_ignore_ascii_case(window_id) {
                let _ = self.backend.button_state(&window, &button, false);
            } else {
                self.held_buttons.push((window, button));
            }
        }
    }

    fn launch_for_window(&self, window: &ComputerWindow) -> Option<&LaunchRecord> {
        self.launches.iter().find(|launch| {
            launch.windows.contains(&window.id)
                || process_belongs_to_group(window.pid, launch.process_group)
        })
    }
}

impl Drop for ComputerSession {
    fn drop(&mut self) {
        self.release_all();
    }
}

struct RegisteredSession {
    session: Weak<Mutex<ComputerSession>>,
    cancelled: Weak<AtomicBool>,
}

static SESSIONS: OnceLock<Mutex<HashMap<String, RegisteredSession>>> = OnceLock::new();

pub struct ComputerSessionRegistration {
    chat_id: String,
    cancelled: Weak<AtomicBool>,
}

impl Drop for ComputerSessionRegistration {
    fn drop(&mut self) {
        let is_current = SESSIONS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&self.chat_id)
            .is_some_and(|registered| registered.cancelled.ptr_eq(&self.cancelled));
        if is_current {
            cancel_for_chat(&self.chat_id);
        }
    }
}

pub fn register_session(
    chat_id: &str,
    session: &Arc<Mutex<ComputerSession>>,
) -> ComputerSessionRegistration {
    let cancelled = session
        .lock()
        .map(|session| session.cancellation_flag())
        .unwrap_or_else(|_| Arc::new(AtomicBool::new(true)));
    let cancelled = Arc::downgrade(&cancelled);
    SESSIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(
            chat_id.to_owned(),
            RegisteredSession {
                session: Arc::downgrade(session),
                cancelled: cancelled.clone(),
            },
        );
    ComputerSessionRegistration {
        chat_id: chat_id.to_owned(),
        cancelled,
    }
}

pub fn cancel_for_chat(chat_id: &str) {
    let registered = SESSIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(chat_id);
    if let Some(registered) = registered {
        if let Some(cancelled) = registered.cancelled.upgrade() {
            cancelled.store(true, Ordering::SeqCst);
        }
        if let Some(session) = registered.session.upgrade()
            && let Ok(mut session) = session.try_lock()
        {
            session.release_all();
        }
    }
}

pub fn cancel_all() {
    let chat_ids = SESSIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for chat_id in chat_ids {
        cancel_for_chat(&chat_id);
    }
}

pub(crate) fn parse_hyprland_windows(bytes: &[u8]) -> Result<Vec<ComputerWindow>, String> {
    let values: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid Hyprland client list: {error}"))?;
    let clients = values
        .as_array()
        .ok_or("Hyprland client list was not an array")?;
    let mut windows = Vec::with_capacity(clients.len());
    for client in clients {
        let Some(address) = client["address"].as_str() else {
            continue;
        };
        let id = normalized_window_id(address)?;
        let pair = |name: &str| {
            client[name]
                .as_array()
                .filter(|values| values.len() == 2)
                .map(|values| {
                    (
                        values[0].as_i64().unwrap_or_default(),
                        values[1].as_i64().unwrap_or_default(),
                    )
                })
                .unwrap_or_default()
        };
        let (x, y) = pair("at");
        let (width, height) = pair("size");
        windows.push(ComputerWindow {
            id,
            pid: client["pid"]
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or_default(),
            class: client["class"].as_str().unwrap_or("").to_owned(),
            title: client["title"].as_str().unwrap_or("").to_owned(),
            workspace_id: client
                .pointer("/workspace/id")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            workspace_name: client
                .pointer("/workspace/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            monitor_id: client["monitor"].as_i64().unwrap_or_default(),
            x: i32::try_from(x).unwrap_or_default(),
            y: i32::try_from(y).unwrap_or_default(),
            width: u32::try_from(width).unwrap_or_default(),
            height: u32::try_from(height).unwrap_or_default(),
            mapped: client["mapped"].as_bool().unwrap_or(true),
            hidden: client["hidden"].as_bool().unwrap_or(false),
            fullscreen: client["fullscreen"].as_i64().unwrap_or_default() != 0
                || client["fullscreenClient"].as_i64().unwrap_or_default() != 0,
            focused: client["focusHistoryID"].as_i64() == Some(0),
            launched_by_reca: false,
            launch_id: None,
        });
    }
    Ok(windows)
}

fn parse_hyprland_monitors(bytes: &[u8]) -> Result<Vec<ComputerMonitor>, String> {
    let values: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid Hyprland monitor list: {error}"))?;
    values
        .as_array()
        .ok_or_else(|| "Hyprland monitor list was not an array".to_owned())?
        .iter()
        .map(|monitor| {
            Ok(ComputerMonitor {
                id: monitor["id"].as_i64().unwrap_or_default(),
                name: monitor["name"]
                    .as_str()
                    .ok_or("Hyprland monitor has no name")?
                    .to_owned(),
                description: monitor["description"].as_str().unwrap_or("").to_owned(),
                x: monitor["x"]
                    .as_i64()
                    .and_then(|value| i32::try_from(value).ok())
                    .unwrap_or_default(),
                y: monitor["y"]
                    .as_i64()
                    .and_then(|value| i32::try_from(value).ok())
                    .unwrap_or_default(),
                width: monitor["width"]
                    .as_u64()
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or_default(),
                height: monitor["height"]
                    .as_u64()
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or_default(),
                focused: monitor["focused"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

pub(crate) fn normalized_window_id(value: &str) -> Result<String, String> {
    let value = value.trim().to_ascii_lowercase();
    let Some(hex) = value.strip_prefix("0x") else {
        return Err(
            "window_id must be a Hyprland address returned by computer_list_windows".into(),
        );
    };
    if hex.is_empty() || !hex.chars().all(|character| character.is_ascii_hexdigit()) {
        return Err("window_id must be a valid Hyprland address".into());
    }
    Ok(value)
}

fn normalized_mouse_button(value: &str) -> Result<String, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "left" => Ok("left".into()),
        "right" => Ok("right".into()),
        "middle" => Ok("middle".into()),
        _ => Err("button must be left, right, or middle".into()),
    }
}

fn mouse_button_code(value: &str) -> Result<&'static str, String> {
    match value {
        "left" => Ok("mouse:272"),
        "right" => Ok("mouse:273"),
        "middle" => Ok("mouse:274"),
        _ => Err("button must be left, right, or middle".into()),
    }
}

pub(crate) fn normalized_key(value: &str) -> Result<String, String> {
    let lower = value.trim().to_ascii_lowercase();
    let key = match lower.as_str() {
        "ctrl" | "control" | "leftctrl" | "ctrl_l" => "CTRL_L",
        "rightctrl" | "ctrl_r" => "CTRL_R",
        "shift" | "leftshift" | "shift_l" => "SHIFT_L",
        "rightshift" | "shift_r" => "SHIFT_R",
        "alt" | "leftalt" | "alt_l" => "ALT_L",
        "rightalt" | "alt_r" => "ALT_R",
        "super" | "meta" | "leftmeta" | "super_l" => "SUPER_L",
        "rightmeta" | "super_r" => "SUPER_R",
        "enter" | "return" => "Return",
        "esc" | "escape" => "Escape",
        "space" => "space",
        "tab" => "Tab",
        "backspace" => "BackSpace",
        "delete" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "page_up" => "Page_Up",
        "pagedown" | "page_down" => "Page_Down",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        _ if lower.len() == 1
            && lower
                .chars()
                .all(|character| character.is_ascii_alphanumeric()) =>
        {
            return Ok(lower);
        }
        _ if lower
            .strip_prefix('f')
            .and_then(|number| number.parse::<u8>().ok())
            .is_some_and(|number| (1..=24).contains(&number)) =>
        {
            return Ok(lower.to_uppercase());
        }
        _ => {
            return Err(format!(
                "Unsupported key {value:?}; use a letter, digit, F1–F24, modifier, navigation key, Enter, Escape, Space, Tab, Backspace, Insert, or Delete"
            ));
        }
    };
    Ok(key.into())
}

pub(crate) fn character_shortcut(character: char) -> Option<(&'static str, &'static str)> {
    let simple = match character {
        'a'..='z' | '0'..='9' => return Some(("", ascii_key(character)?)),
        'A'..='Z' => return Some(("SHIFT", ascii_key(character.to_ascii_lowercase())?)),
        ' ' => ("", "space"),
        '\n' | '\r' => ("", "Return"),
        '\t' => ("", "Tab"),
        '-' => ("", "minus"),
        '_' => ("SHIFT", "minus"),
        '=' => ("", "equal"),
        '+' => ("SHIFT", "equal"),
        '[' => ("", "bracketleft"),
        '{' => ("SHIFT", "bracketleft"),
        ']' => ("", "bracketright"),
        '}' => ("SHIFT", "bracketright"),
        ';' => ("", "semicolon"),
        ':' => ("SHIFT", "semicolon"),
        '\'' => ("", "apostrophe"),
        '"' => ("SHIFT", "apostrophe"),
        ',' => ("", "comma"),
        '<' => ("SHIFT", "comma"),
        '.' => ("", "period"),
        '>' => ("SHIFT", "period"),
        '/' => ("", "slash"),
        '?' => ("SHIFT", "slash"),
        '\\' => ("", "backslash"),
        '|' => ("SHIFT", "backslash"),
        '`' => ("", "grave"),
        '~' => ("SHIFT", "grave"),
        '!' => ("SHIFT", "1"),
        '@' => ("SHIFT", "2"),
        '#' => ("SHIFT", "3"),
        '$' => ("SHIFT", "4"),
        '%' => ("SHIFT", "5"),
        '^' => ("SHIFT", "6"),
        '&' => ("SHIFT", "7"),
        '*' => ("SHIFT", "8"),
        '(' => ("SHIFT", "9"),
        ')' => ("SHIFT", "0"),
        _ => return None,
    };
    Some(simple)
}

fn ascii_key(character: char) -> Option<&'static str> {
    const KEYS: [&str; 36] = [
        "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "a", "b", "c", "d", "e", "f", "g", "h",
        "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    character
        .to_digit(36)
        .and_then(|index| KEYS.get(index as usize).copied())
}

fn executable_in_path(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return path.is_file().then_some(path);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|directory| {
        let path = directory.join(program);
        path.is_file().then_some(path)
    })
}

fn process_belongs_to_group(pid: u32, group: u32) -> bool {
    if pid == group {
        return true;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, fields)) = stat.rsplit_once(") ") else {
        return false;
    };
    fields
        .split_whitespace()
        .nth(2)
        .and_then(|value| value.parse::<u32>().ok())
        == Some(group)
}

fn window_matches(
    window: &ComputerWindow,
    expected_class: Option<&str>,
    expected_title: Option<&str>,
) -> bool {
    let contains = |value: &str, expected: Option<&str>| {
        expected.is_none_or(|expected| {
            value
                .to_ascii_lowercase()
                .contains(&expected.trim().to_ascii_lowercase())
        })
    };
    contains(&window.class, expected_class) && contains(&window.title, expected_title)
}

fn reap_child(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBackend {
        actions: Arc<Mutex<Vec<String>>>,
        windows: Vec<ComputerWindow>,
    }

    impl MockBackend {
        fn new(actions: Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                actions,
                windows: vec![ComputerWindow {
                    id: "0xabc".into(),
                    pid: u32::MAX,
                    class: "test".into(),
                    title: "Test window".into(),
                    workspace_id: 1,
                    workspace_name: "1".into(),
                    monitor_id: 0,
                    x: 10,
                    y: 20,
                    width: 640,
                    height: 480,
                    mapped: true,
                    hidden: false,
                    fullscreen: false,
                    focused: false,
                    launched_by_reca: false,
                    launch_id: None,
                }],
            }
        }

        fn record(&self, action: impl Into<String>) {
            self.actions.lock().unwrap().push(action.into());
        }
    }

    impl ComputerBackend for MockBackend {
        fn name(&self) -> &'static str {
            "mock"
        }

        fn list_windows(&self) -> Result<Vec<ComputerWindow>, String> {
            Ok(self.windows.clone())
        }

        fn list_monitors(&self) -> Result<Vec<ComputerMonitor>, String> {
            Ok(vec![])
        }

        fn focus_window(&self, window_id: &str) -> Result<(), String> {
            self.record(format!("focus:{window_id}"));
            Ok(())
        }

        fn set_fullscreen(&self, window_id: &str, fullscreen: bool) -> Result<(), String> {
            self.record(format!("fullscreen:{window_id}:{fullscreen}"));
            Ok(())
        }

        fn capture_window(&self, window_id: &str) -> Result<Vec<u8>, String> {
            self.record(format!("capture:{window_id}"));
            Ok(vec![])
        }

        fn capture_monitor(&self, output: &str) -> Result<Vec<u8>, String> {
            self.record(format!("capture-output:{output}"));
            Ok(vec![])
        }

        fn move_pointer(&self, window_id: &str, x: u32, y: u32) -> Result<(i32, i32), String> {
            self.record(format!("move:{window_id}:{x}:{y}"));
            Ok((x as i32, y as i32))
        }

        fn button_state(&self, window_id: &str, button: &str, down: bool) -> Result<(), String> {
            self.record(format!("button:{window_id}:{button}:{down}"));
            Ok(())
        }

        fn scroll(&self, window_id: &str, horizontal: i32, vertical: i32) -> Result<(), String> {
            self.record(format!("scroll:{window_id}:{horizontal}:{vertical}"));
            Ok(())
        }

        fn type_text(&self, window_id: &str, text: &str) -> Result<(), String> {
            self.record(format!("type:{window_id}:{}", text.len()));
            Ok(())
        }

        fn key_state(&self, window_id: &str, key: &str, down: bool) -> Result<String, String> {
            let key = normalized_key(key)?;
            self.record(format!("key:{window_id}:{key}:{down}"));
            Ok(key)
        }

        fn close_window(&self, window_id: &str) -> Result<(), String> {
            self.record(format!("close:{window_id}"));
            Ok(())
        }
    }

    #[test]
    fn parses_hyprland_native_window_and_monitor_metadata() {
        let windows = parse_hyprland_windows(
            br#"[{"address":"0xABC","pid":42,"class":"demo","title":"Demo","workspace":{"id":3,"name":"dev"},"monitor":1,"at":[100,200],"size":[800,600],"mapped":true,"hidden":false,"fullscreen":2,"focusHistoryID":0}]"#,
        )
        .unwrap();
        assert_eq!(windows[0].id, "0xabc");
        assert_eq!((windows[0].x, windows[0].y), (100, 200));
        assert_eq!((windows[0].width, windows[0].height), (800, 600));
        assert!(windows[0].fullscreen);
        assert!(windows[0].focused);

        let monitors = parse_hyprland_monitors(
            br#"[{"id":1,"name":"DP-1","description":"Display","x":0,"y":0,"width":2560,"height":1440,"focused":true}]"#,
        )
        .unwrap();
        assert_eq!(monitors[0].name, "DP-1");
        assert_eq!((monitors[0].width, monitors[0].height), (2560, 1440));
    }

    #[test]
    fn cancellation_releases_every_held_key_and_button() {
        let actions = Arc::new(Mutex::new(Vec::new()));
        let session = Arc::new(Mutex::new(ComputerSession::with_backend(Box::new(
            MockBackend::new(actions.clone()),
        ))));
        {
            let mut session = session.lock().unwrap();
            session
                .keys("0xabc", &["ctrl".into(), "a".into()], "down")
                .unwrap();
            session.button("0xabc", "left", true).unwrap();
        }
        let registration = register_session("release-test", &session);
        cancel_for_chat("release-test");
        drop(registration);

        let actions = actions.lock().unwrap();
        assert!(actions.contains(&"key:0xabc:CTRL_L:false".to_owned()));
        assert!(actions.contains(&"key:0xabc:a:false".to_owned()));
        assert!(actions.contains(&"button:0xabc:left:false".to_owned()));
        assert!(session.lock().unwrap().ensure_active().is_err());
    }

    #[test]
    fn stale_registration_cannot_cancel_a_replacement_session() {
        let first = Arc::new(Mutex::new(ComputerSession::test_session()));
        let second = Arc::new(Mutex::new(ComputerSession::test_session()));
        let first_registration = register_session("replacement-test", &first);
        let second_registration = register_session("replacement-test", &second);
        drop(first_registration);
        assert!(second.lock().unwrap().ensure_active().is_ok());
        drop(second_registration);
        assert!(second.lock().unwrap().ensure_active().is_err());
    }

    #[test]
    fn close_rejects_windows_not_launched_by_reca() {
        let actions = Arc::new(Mutex::new(Vec::new()));
        let mut session =
            ComputerSession::with_backend(Box::new(MockBackend::new(actions.clone())));
        let error = session.close("0xabc").unwrap_err();
        assert!(error.contains("launched by this Work session"));
        assert!(
            !actions
                .lock()
                .unwrap()
                .iter()
                .any(|item| item.starts_with("close:"))
        );
    }

    #[test]
    fn window_ids_and_keys_are_strictly_validated() {
        assert_eq!(normalized_window_id("0xABC").unwrap(), "0xabc");
        assert!(normalized_window_id("activewindow").is_err());
        assert_eq!(normalized_key("Ctrl").unwrap(), "CTRL_L");
        assert!(normalized_key("launch-terminal").is_err());
    }
}
