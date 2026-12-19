use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Project {
    root: PathBuf,
}
impl Project {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("reca-bs-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir(root.join("workspace")).unwrap();
        Self { root }
    }
    fn workspace(&self) -> PathBuf {
        self.root.join("workspace")
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_reca-bs"));
        c.arg("-C")
            .arg(self.workspace())
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("RECA_BS_TERMINAL_ID", "test-terminal")
            // Ordinary full-access fixtures must not discover or touch the
            // test runner's real desktop. Desktop tests opt in explicitly.
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .env_remove("OPENROUTER_API_KEY");
        c
    }
    fn script(&self, value: serde_json::Value) -> PathBuf {
        let path = self.root.join("script.json");
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        path
    }
    fn sessions(&self) -> Vec<serde_json::Value> {
        let dir = self.root.join("data/reca/bs/sessions");
        let mut sessions = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| {
                let path = e.unwrap().path();
                (path.extension().is_some_and(|x| x == "json"))
                    .then(|| serde_json::from_slice(&fs::read(path).unwrap()).unwrap())
            })
            .collect::<Vec<serde_json::Value>>();
        sessions.sort_by(|a, b| b["updated_at"].as_str().cmp(&a["updated_at"].as_str()));
        sessions
    }
    #[cfg(unix)]
    fn fake_desktop(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for (name, body) in [
            ("hyprctl", include_str!("fixtures/computer-hyprctl.sh")),
            ("grim", "#!/bin/sh\ncat \"$RECA_BS_TEST_CAPTURE\"\n"),
        ] {
            let path = bin.join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        image::RgbImage::from_pixel(8, 4, image::Rgb([12, 34, 56]))
            .save(self.root.join("capture.png"))
            .unwrap();
        bin
    }
    #[cfg(unix)]
    fn fake_codex(&self, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.root.join("bin");
        fs::create_dir(&bin).unwrap();
        let path = bin.join("codex");
        let body = script
            .strip_prefix("#!/bin/sh\n")
            .unwrap_or(script)
            .replace("cat >/dev/null\n", "");
        fs::write(
            &path,
            format!("{}\n{body}", include_str!("fixtures/codex-handshake.sh")),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        bin
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn success(o: &Output) {
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}
fn path_with(bin: &Path) -> String {
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

#[test]
#[cfg(unix)]
fn native_desktop_batch_preserves_real_pixels_and_revokes_permission_on_next_invocation() {
    let p = Project::new();
    let bin = p.fake_desktop();
    let script=p.script(serde_json::json!([
        {"tool_calls":[{"name":"list_windows","arguments":{}},{"name":"inspect_window","arguments":{"window":"active"}}]},
        {"content":"Offline capture complete"}
    ]));
    let first = p
        .command()
        .args(["--backend", "mock", "-fa", "-fno", "--mock-script"])
        .arg(script)
        .env("PATH", path_with(&bin))
        .env("HYPRLAND_INSTANCE_SIGNATURE", "offline-fixture")
        .env("RECA_BS_TEST_CAPTURE", p.root.join("capture.png"))
        .env("RECA_BS_TEST_DESKTOP_LOG", p.root.join("desktop.log"))
        .arg("inspect fixture")
        .output()
        .unwrap();
    success(&first);
    assert!(!String::from_utf8_lossy(&first.stderr).contains("Captured"));
    let sessions = p.sessions();
    let history = sessions[0]["messages"].as_array().unwrap();
    let image = history
        .iter()
        .position(|m| m["reca_bs_computer_image"] == true)
        .unwrap();
    assert_eq!(history[image - 1]["role"], "tool");
    assert_eq!(history[image - 2]["role"], "tool");
    assert!(
        history[image]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,")
    );
    assert_eq!(sessions[0]["computer_log"].as_array().unwrap().len(), 4);
    let before = fs::read(p.root.join("desktop.log")).unwrap();
    let script=p.script(serde_json::json!([{ "tool_calls":[{"name":"inspect_window","arguments":{}}]}, {"content":"Desktop permission correctly revoked"}]));
    let second = p
        .command()
        .args(["--backend", "mock", "-wa", "-fno", "--mock-script"])
        .arg(script)
        .env("PATH", path_with(&bin))
        .env("HYPRLAND_INSTANCE_SIGNATURE", "offline-fixture")
        .env("RECA_BS_TEST_DESKTOP_LOG", p.root.join("desktop.log"))
        .arg("no desktop permission")
        .output()
        .unwrap();
    success(&second);
    assert!(String::from_utf8_lossy(&second.stderr).contains("permission is not enabled"));
    assert_eq!(before, fs::read(p.root.join("desktop.log")).unwrap());
}

#[test]
#[cfg(target_os = "linux")]
fn desktop_approval_pty_decline_and_escape_send_no_input() {
    use std::io::Write;
    for key in [b'n', 0x1b, b'y', 0x03] {
        let p = Project::new();
        let bin = p.fake_desktop();
        let script = p.script(serde_json::json!([
            {"tool_calls":[{"name":"inspect_window","arguments":{}}]},
            {"tool_calls":[{"name":"type_text","arguments":{"text":"harmless"}}]},
            {"content":"Finished exact-action approval test"}
        ]));
        let (mut master, slave) = terminal_pair();
        let mut child = p
            .command()
            .args(["--backend", "mock", "-fa", "-fno", "--mock-script"])
            .arg(script)
            .arg("test input")
            .env("PATH", path_with(&bin))
            .env("HYPRLAND_INSTANCE_SIGNATURE", "offline-fixture")
            .env("RECA_BS_TEST_CAPTURE", p.root.join("capture.png"))
            .env("RECA_BS_TEST_DESKTOP_LOG", p.root.join("desktop.log"))
            .env("TERM", "xterm-256color")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        let prompt = terminal_until(&mut master, &mut child, "Allow this exact action?");
        assert!(prompt.contains("type_text") && prompt.contains("Offline fixture"));
        assert!(
            !fs::read_to_string(p.root.join("desktop.log"))
                .unwrap()
                .contains("dispatch")
        );
        master.write_all(&[key]).unwrap();
        if !matches!(key, 0x1b | 0x03) {
            terminal_until(
                &mut master,
                &mut child,
                "Finished exact-action approval test",
            );
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if child.try_wait().unwrap().is_none() {
            let _ = child.kill();
            panic!("approval did not complete");
        }
        assert_eq!(child.wait().unwrap().success(), !matches!(key, 0x1b | 0x03));
        let log = fs::read_to_string(p.root.join("desktop.log")).unwrap();
        assert_eq!(log.contains("dispatch sendshortcut"), key == b'y');
    }
}

#[test]
#[cfg(unix)]
fn codex_dynamic_capture_returns_image_content_not_a_path() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    let bin = p.fake_desktop();
    let codex = bin.join("codex");
    fs::write(&codex, include_str!("fixtures/codex-computer.sh")).unwrap();
    fs::set_permissions(codex, fs::Permissions::from_mode(0o700)).unwrap();
    let output = p
        .command()
        .args(["-c", "-fa", "-fno", "inspect fixture"])
        .env("PATH", path_with(&bin))
        .env("HYPRLAND_INSTANCE_SIGNATURE", "offline-fixture")
        .env("RECA_BS_TEST_CAPTURE", p.root.join("capture.png"))
        .env("RECA_BS_TEST_PROTOCOL", p.root.join("protocol.jsonl"))
        .output()
        .unwrap();
    success(&output);
    let requests = fs::read_to_string(p.root.join("protocol.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let result = requests.iter().find(|r| r["id"] == "desktop-call").unwrap();
    let tools = requests
        .iter()
        .find(|r| r["method"] == "thread/start")
        .unwrap()["params"]["dynamicTools"]
        .as_array()
        .unwrap();
    assert_eq!(tools.len(), 13);
    assert!(tools.iter().any(|tool| tool["name"] == "type_text"));
    assert_eq!(result["result"]["success"], true);
    assert_eq!(result["result"]["contentItems"][1]["type"], "inputImage");
    assert!(
        result["result"]["contentItems"][1]["imageUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,")
    );
    assert_eq!(p.sessions()[0]["computer_tools_registered"], true);
}

#[test]
fn full_access_without_a_desktop_keeps_native_coding_usable() {
    let p = Project::new();
    let output = p
        .command()
        .args(["--backend", "mock", "-fa", "-no", "inspect the workspace"])
        .output()
        .unwrap();
    success(&output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Mock session completed"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Computer tools unavailable: computer use requires a Hyprland session")
    );
    assert!(
        p.sessions()[0]["computer_log"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
#[cfg(unix)]
fn full_access_resumes_older_codex_threads_without_fabricating_desktop_support() {
    let p = Project::new();
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EVENTS'\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    p.fake_desktop();
    let protocol = p.root.join("protocol.jsonl");
    success(
        &p.command()
            .args(["-c", "-wa", "-fno", "first coding turn"])
            .env("PATH", path_with(&bin))
            .env("RECA_BS_TEST_PROTOCOL", &protocol)
            .output()
            .unwrap(),
    );
    let id = p.sessions()[0]["id"].clone();
    let output = p
        .command()
        .args(["-c", "-fa", "-no", "continue coding"])
        .env("PATH", path_with(&bin))
        .env("HYPRLAND_INSTANCE_SIGNATURE", "offline-fixture")
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .output()
        .unwrap();
    success(&output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("predates RECA-BS computer tools"));
    let requests = fs::read_to_string(protocol)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let resume = requests
        .iter()
        .find(|r| r["method"] == "thread/resume")
        .unwrap();
    assert_eq!(resume["params"]["threadId"], "session-123");
    assert_eq!(resume["params"]["permissions"], ":danger-full-access");
    assert!(resume["params"].get("dynamicTools").is_none());
    assert!(
        resume["params"]["developerInstructions"]
            .as_str()
            .unwrap()
            .contains("predates")
    );
    assert!(!requests.iter().any(|r| r["method"] == "model/list"));
    let sessions = p.sessions();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], id);
    assert_eq!(sessions[0]["computer_tools_registered"], false);
}

#[test]
#[cfg(unix)]
fn full_access_with_a_text_only_codex_model_keeps_coding_usable() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    let bin = p.fake_desktop();
    let codex = bin.join("codex");
    fs::write(&codex, include_str!("fixtures/codex-computer.sh")).unwrap();
    fs::set_permissions(codex, fs::Permissions::from_mode(0o700)).unwrap();
    let output = p
        .command()
        .args(["-c", "-fa", "-no", "continue without desktop vision"])
        .env("PATH", path_with(&bin))
        .env("HYPRLAND_INSTANCE_SIGNATURE", "offline-fixture")
        .env("RECA_BS_TEST_TEXT_MODEL", "1")
        .env("RECA_BS_TEST_PROTOCOL", p.root.join("protocol.jsonl"))
        .output()
        .unwrap();
    success(&output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not report image support"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Offline image protocol verified"));
    assert_eq!(p.sessions()[0]["computer_tools_registered"], false);
}

#[test]
fn cli_help_conflict_and_default_binary() {
    let help = Command::new(env!("CARGO_BIN_EXE_reca-bs"))
        .arg("-h")
        .output()
        .unwrap();
    success(&help);
    assert!(String::from_utf8_lossy(&help.stdout).contains("-fno"));
    assert!(String::from_utf8_lossy(&help.stdout).contains("confirmed computer use"));
    assert!(!String::from_utf8_lossy(&help.stdout).contains("--computer-use"));
    let conflict = Command::new(env!("CARGO_BIN_EXE_reca-bs"))
        .args(["-wa", "-fa", "task"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
}
#[test]
fn final_only_mock_and_result() {
    let p = Project::new();
    let result = p.root.join("result.json");
    let o = p
        .command()
        .args(["--backend", "mock", "-no", "-fno", "--result-json"])
        .arg(&result)
        .arg("inspect")
        .output()
        .unwrap();
    success(&o);
    assert!(
        o.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(String::from_utf8_lossy(&o.stdout).contains("Mock session completed"));
    let result: serde_json::Value = serde_json::from_slice(&fs::read(result).unwrap()).unwrap();
    assert_eq!(result["turns"], 2);
}
#[test]
fn contextual_multifile_coding_preserves_user_changes() {
    let p = Project::new();
    fs::write(p.workspace().join("a.rs"), "// user work\nfn old() {}\n").unwrap();
    let script = p.script(serde_json::json!([
        {"tool_calls":[{"name":"read_file","arguments":{"path":"a.rs","symbol":"old"}}]},
        {"tool_calls":[{"name":"apply_patch","arguments":{"operations":[
            {"op":"edit","path":"a.rs","expected_revision":"$revision:a.rs","replacements":[{"old":"fn old() {}","new":"fn new() {}"}]},
            {"op":"create","path":"b.rs","content":"fn b() {}\n"}
        ]}}]},
        {"tool_calls":[{"name":"apply_patch","arguments":{"operations":[{"op":"rename","path":"b.rs","to":"c.rs","expected_revision":"$revision:b.rs"}]}}]},
        {"tool_calls":[{"name":"apply_patch","arguments":{"operations":[{"op":"delete","path":"c.rs","expected_revision":"$revision:c.rs"}]}}]},
        {"content":"Implemented and inspected."}
    ]));
    let o = p
        .command()
        .args(["--backend", "mock", "--mock-script"])
        .arg(script)
        .args(["-fno", "code"])
        .output()
        .unwrap();
    success(&o);
    assert_eq!(
        fs::read_to_string(p.workspace().join("a.rs")).unwrap(),
        "// user work\nfn new() {}\n"
    );
    assert!(!p.workspace().join("b.rs").exists());
    assert!(!p.workspace().join("c.rs").exists());
}
#[test]
fn native_conflict_does_not_change_any_file() {
    let p = Project::new();
    fs::write(p.workspace().join("a"), "unchanged").unwrap();
    let script = p.script(serde_json::json!([
        {"tool_calls":[{"name":"apply_patch","arguments":{"operations":[{"op":"create","path":"new","content":"data"},{"op":"edit","path":"a","expected_revision":"stale","replacements":[{"old":"unchanged","new":"changed"}]}]}}]},
        {"content":"Conflict inspected; files preserved."}
    ]));
    let o = p
        .command()
        .args(["--backend", "mock", "--mock-script"])
        .arg(script)
        .args(["-fno", "code"])
        .output()
        .unwrap();
    success(&o);
    assert!(!p.workspace().join("new").exists());
    assert_eq!(
        fs::read_to_string(p.workspace().join("a")).unwrap(),
        "unchanged"
    );
}
#[test]
fn mock_budget_exhaustion_is_an_error() {
    let p = Project::new();
    let o = p
        .command()
        .args(["--backend", "mock", "--max-turns", "1", "-fno", "inspect"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("reached 1 rounds"));
}

#[test]
fn persistent_processes_terminal_isolation_and_resume() {
    let p = Project::new();
    success(
        &p.command()
            .args([
                "--backend",
                "mock",
                "-fno",
                "Remember src/parser.rs and add tests next",
            ])
            .output()
            .unwrap(),
    );
    let first = p.sessions().remove(0);
    success(
        &p.command()
            .args(["--backend", "mock", "-fno", "now add tests"])
            .output()
            .unwrap(),
    );
    let saved = p.sessions();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["id"], first["id"]);
    let messages = saved[0]["messages"].as_array().unwrap();
    assert_eq!(messages.iter().filter(|m| m["role"] == "tool").count(), 2);
    assert!(
        messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("src/parser.rs")
    );
    assert!(messages.iter().any(|m| m["tool_calls"].is_array()));
    assert!(saved[0].get("full_access").is_none());
    success(
        &p.command()
            .env("RECA_BS_TERMINAL_ID", "another-terminal")
            .args(["--backend", "mock", "-fno", "fresh terminal"])
            .output()
            .unwrap(),
    );
    assert_eq!(p.sessions().len(), 2);
    let list = p.command().arg("--sessions").output().unwrap();
    success(&list);
    assert!(String::from_utf8_lossy(&list.stdout).contains("2. Remember src/parser.rs"));
    let other = p.root.join("another-workspace");
    fs::create_dir(&other).unwrap();
    let mut resumed = p.command();
    resumed
        .current_dir(&other)
        .args(["-re", "2", "-fno", "continue fixing the tests"]);
    // -C still supplies another directory; resume must restore the saved directory.
    let args = resumed.get_args().map(|a| a.to_owned()).collect::<Vec<_>>();
    let mut resumed = Command::new(env!("CARGO_BIN_EXE_reca-bs"));
    resumed
        .args(&args[2..])
        .current_dir(&other)
        .env("XDG_CONFIG_HOME", p.root.join("config"))
        .env("XDG_DATA_HOME", p.root.join("data"))
        .env("RECA_BS_TERMINAL_ID", "restarted-shell");
    success(&resumed.output().unwrap());
    let saved = p.sessions();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0]["id"], first["id"]);
    assert_eq!(
        saved[0]["workspace"],
        p.workspace().to_string_lossy().as_ref()
    );
    assert_eq!(
        saved[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "user")
            .count(),
        3
    );
    // Resume changes only the agent cwd, but the same invoking shell can keep
    // using that active resumed session until its own directory changes.
    let output = Command::new(env!("CARGO_BIN_EXE_reca-bs"))
        .current_dir(&other)
        .env("XDG_CONFIG_HOME", p.root.join("config"))
        .env("XDG_DATA_HOME", p.root.join("data"))
        .env("RECA_BS_TERMINAL_ID", "restarted-shell")
        .args(["--backend", "mock", "-fno", "and keep going"])
        .output()
        .unwrap();
    success(&output);
    assert_eq!(p.sessions().len(), 2);
    assert_eq!(p.sessions()[0]["id"], first["id"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(p.root.join("data/reca/bs/sessions"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(
                p.root
                    .join("data/reca/bs/sessions")
                    .join(format!("{}.json", first["id"].as_str().unwrap()))
            )
            .unwrap()
            .permissions()
            .mode()
                & 0o777,
            0o600
        );
    }
}

#[test]
fn epoch_transitions_and_corrupt_active_context_start_fresh() {
    let p = Project::new();
    success(
        &p.command()
            .env("RECA_BS_DIRECTORY_EPOCH", "1")
            .args(["--backend", "mock", "-fno", "first"])
            .output()
            .unwrap(),
    );
    success(
        &p.command()
            .env("RECA_BS_DIRECTORY_EPOCH", "3")
            .args(["--backend", "mock", "-fno", "returned"])
            .output()
            .unwrap(),
    );
    assert_eq!(p.sessions().len(), 2);
    let current = p.sessions().remove(0);
    fs::write(
        p.root
            .join("data/reca/bs/sessions")
            .join(format!("{}.json", current["id"].as_str().unwrap())),
        b"broken checkpoint",
    )
    .unwrap();
    let output = p
        .command()
        .env("RECA_BS_DIRECTORY_EPOCH", "3")
        .args(["--backend", "mock", "-fno", "recover"])
        .output()
        .unwrap();
    success(&output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("no context restored"));
    let output = p
        .command()
        .args([
            "--resume",
            current["id"].as_str().unwrap(),
            "-fno",
            "continue",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Resumed"));
}

#[cfg(unix)]
#[test]
fn bash_and_fish_hooks_detect_leave_and_return_and_new_shells() {
    use std::os::unix::fs::symlink;
    for shell in ["bash", "fish"] {
        if Command::new(shell).arg("--version").output().is_err() {
            continue;
        }
        let p = Project::new();
        let bin = p.root.join("bin");
        fs::create_dir(&bin).unwrap();
        symlink(env!("CARGO_BIN_EXE_reca-bs"), bin.join("reca-bs")).unwrap();
        let integration =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("shell/reca-bs.{shell}"));
        let script = "source \"$RECA_TEST_INTEGRATION\"\nreca-bs --backend mock -fno first\nreca-bs --backend mock -fno second\ncd ..\ncd workspace\nreca-bs --backend mock -fno returned\n";
        let mut c = Command::new(shell);
        c.arg("-c")
            .arg(script)
            .current_dir(p.workspace())
            .env("PATH", path_with(&bin))
            .env("RECA_TEST_INTEGRATION", integration)
            .env("XDG_CONFIG_HOME", p.root.join("config"))
            .env("XDG_DATA_HOME", p.root.join("data"));
        success(&c.output().unwrap());
        assert_eq!(p.sessions().len(), 2, "{shell}");
        assert_eq!(
            p.sessions()[1]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user")
                .count(),
            2
        );
        success(&c.output().unwrap());
        assert_eq!(p.sessions().len(), 4, "new {shell} starts fresh");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_shell_identity_without_hooks_shares_only_with_same_shell() {
    use std::os::unix::fs::symlink;
    let p = Project::new();
    let bin = p.root.join("bin");
    fs::create_dir(&bin).unwrap();
    symlink(env!("CARGO_BIN_EXE_reca-bs"), bin.join("reca-bs")).unwrap();
    let mut shell = Command::new("bash");
    shell
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "reca-bs --backend mock -fno first; reca-bs --backend mock -fno second; :",
        ])
        .current_dir(p.workspace())
        .env("PATH", path_with(&bin))
        .env("XDG_CONFIG_HOME", p.root.join("config"))
        .env("XDG_DATA_HOME", p.root.join("data"))
        .env_remove("RECA_BS_TERMINAL_ID")
        .env_remove("RECA_BS_DIRECTORY_EPOCH");
    success(&shell.output().unwrap());
    assert_eq!(p.sessions().len(), 1);
    success(&shell.output().unwrap());
    assert_eq!(p.sessions().len(), 2);
}

#[cfg(target_os = "linux")]
#[test]
fn original_reca_still_opens_and_quits_cleanly() {
    use std::io::Write;
    let p = Project::new();
    let (mut master, slave) = terminal_pair();
    let mut child = Command::new(env!("CARGO_BIN_EXE_reca"))
        .current_dir(p.workspace())
        .env("XDG_CONFIG_HOME", p.root.join("config"))
        .env("XDG_DATA_HOME", p.root.join("data"))
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    terminal_until(&mut master, &mut child, "Ask RECA");
    master.write_all(b"\x11").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
        panic!("original RECA did not quit");
    }
    success(&child.wait_with_output().unwrap());
    let mut after = unsafe { std::mem::zeroed::<libc::termios>() };
    use std::os::fd::AsRawFd;
    assert_eq!(unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut after) }, 0);
    assert_ne!(after.c_lflag & libc::ICANON, 0);
}

#[cfg(unix)]
#[test]
fn consecutive_codex_invocations_resume_real_thread_and_reapply_permissions() {
    let p = Project::new();
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EVENTS'\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    let protocol = p.root.join("protocol");
    let mut c = p.command();
    c.env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .args(["-c", "-fa", "-fno", "first"]);
    success(&c.output().unwrap());
    success(
        &p.command()
            .env("PATH", path_with(&bin))
            .env("RECA_BS_TEST_PROTOCOL", &protocol)
            .args(["-c", "-dw", "-fno", "second"])
            .output()
            .unwrap(),
    );
    assert_eq!(p.sessions().len(), 1);
    let protocol = fs::read_to_string(protocol).unwrap();
    let requests = protocol
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect::<Vec<_>>();
    let threads = requests
        .iter()
        .filter(|r| r["method"] == "thread/start" || r["method"] == "thread/resume")
        .collect::<Vec<_>>();
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[0]["params"]["permissions"], ":danger-full-access");
    assert_eq!(threads[1]["method"], "thread/resume");
    assert_eq!(threads[1]["params"]["threadId"], "session-123");
    assert_eq!(threads[1]["params"]["permissions"], "reca_bs");
    assert_eq!(threads[1]["params"]["config"]["web_search"], "disabled");
}

#[cfg(unix)]
#[test]
fn codex_structured_file_events_render_diffs_and_failed_edits_are_errors() {
    let p = Project::new();
    let change = serde_json::json!({"method":"item/completed","params":{"threadId":"session-123","item":{"id":"edit-1","type":"fileChange","status":"completed","changes":[{"path":"main.rs","kind":{"type":"add"},"diff":"+fn main() {}\n"},{"path":"old.txt","kind":{"type":"delete"},"diff":"-old\n"}]}}});
    let failed = serde_json::json!({"method":"item/completed","params":{"threadId":"session-123","item":{"id":"edit-2","type":"fileChange","status":"failed","changes":[{"path":"not_created.rs","kind":{"type":"add"},"diff":"+unapplied"}]}}});
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EVENTS'\n{change}\n{failed}\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    let output = p
        .command()
        .env("PATH", path_with(&bin))
        .args(["-c", "-no", "render events"])
        .output()
        .unwrap();
    success(&output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Created main.rs\n+fn main() {}"));
    assert!(stderr.contains("Removed old.txt"));
    assert!(stderr.contains("File change failed"));
    assert!(!stderr.contains("Created not_created.rs"));
    assert!(!stderr.contains("\"changes\"") && !stderr.contains("\"diff\""));
}

#[cfg(unix)]
#[test]
fn context_milestones_survive_invocations_and_stats_does_not_contact_provider() {
    let fresh = Project::new();
    let empty = fresh
        .command()
        .args(["--backend", "mock", "--stats"])
        .output()
        .unwrap();
    success(&empty);
    assert!(String::from_utf8_lossy(&empty.stdout).contains("provider usage unavailable"));
    assert!(fresh.sessions().is_empty());
    let p = Project::new();
    let mut events = String::new();
    for input in [24, 25, 26, 50, 51] {
        let event = serde_json::json!({"method":"thread/tokenUsage/updated","params":{"threadId":"session-123","tokenUsage":{"last":{"inputTokens":input,"outputTokens":2},"total":{"inputTokens":999999},"modelContextWindow":100}}});
        events.push_str(&format!("{event}\n"));
    }
    for line in include_str!("fixtures/codex-coding-events.jsonl")
        .lines()
        .filter(|s| !s.contains("thread/tokenUsage/updated"))
    {
        events.push_str(line);
        events.push('\n');
    }
    let bin = p.fake_codex(&format!("cat <<'RECA_EVENTS'\n{events}RECA_EVENTS\n"));
    let protocol = p.root.join("protocol.jsonl");
    let first = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .args(["-c", "-no", "first"])
        .output()
        .unwrap();
    success(&first);
    let text = String::from_utf8_lossy(&first.stderr);
    assert_eq!(text.matches("Context:").count(), 2, "{text}");
    assert!(text.contains("25/100") && text.contains("50/100"));
    assert!(!text.contains("999999")); // Cumulative totals are not current context.
    let second = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .args(["-c", "-no", "second"])
        .output()
        .unwrap();
    success(&second);
    assert!(!String::from_utf8_lossy(&second.stderr).contains("Context:"));
    let before = fs::read(&protocol).unwrap();
    let stats = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .args(["-c", "--stats"])
        .output()
        .unwrap();
    success(&stats);
    assert!(
        String::from_utf8_lossy(&stats.stdout).contains("51/100 input tokens (provider reported)")
    );
    assert!(stats.stderr.is_empty());
    assert_eq!(fs::read(&protocol).unwrap(), before);
}

#[test]
fn native_diffs_not_json_and_disabled_search_reaches_model_as_error() {
    let p = Project::new();
    let script = p.script(serde_json::json!([
        {"tool_calls":[{"name":"apply_patch","arguments":{"operations":[{"op":"create","path":"hello.rs","content":"fn main() {}\n"}]}},{"name":"web_search","arguments":{"query":"Rust"}}]},
        {"content":"Created hello.rs; search is disabled."}
    ]));
    let output = p
        .command()
        .args(["--backend", "mock", "--mock-script"])
        .arg(script)
        .args(["-dw", "-no", "test"])
        .output()
        .unwrap();
    success(&output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Created ")
            && stderr.contains("hello.rs")
            && stderr.contains("+fn main() {}"),
        "{stderr}"
    );
    assert!(!stderr.contains("\"diff\"") && !stderr.contains("\"operations\""));
    assert!(stderr.contains("web search is disabled"));
    let saved = p.sessions().remove(0);
    assert!(saved["messages"].as_array().unwrap().iter().any(|m| {
        m["role"] == "tool"
            && m["content"]
                .as_str()
                .unwrap()
                .contains("web search is disabled")
    }));
}
#[test]
fn disabling_web_rejects_every_browsing_tool_and_keeps_errors_in_final_only_mode() {
    let p = Project::new();
    let calls=reca::web::definitions().iter().map(|d|serde_json::json!({"name":d["function"]["name"],"arguments":{"query":"Rust","url":"https://rust-lang.org/","url_or_result_id":"https://rust-lang.org/","page_id":"page_unknown","text":"Rust","queries":["Rust"]}})).collect::<Vec<_>>();
    let script = p.script(
        serde_json::json!([{"tool_calls":calls},{"content":"No web tools were executed."}]),
    );
    let output = p
        .command()
        .args(["--backend", "mock", "--mock-script"])
        .arg(script)
        .args(["-dw", "-fno", "research"])
        .output()
        .unwrap();
    success(&output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("web search is disabled"));
    let session = p.sessions().remove(0);
    let results = session["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 6);
    assert!(results.iter().all(|m| {
        m["content"]
            .as_str()
            .unwrap()
            .contains("web search is disabled")
    }));
    assert!(!p.root.join("cache/reca/web-cache.sqlite3").exists());
}

#[cfg(target_os = "linux")]
fn theatrical_output(command: &mut Command) -> (Output, String) {
    terminal_output(command, false)
}

#[cfg(target_os = "linux")]
fn terminal_output(command: &mut Command, stdout_tty: bool) -> (Output, String) {
    use std::io::Read;
    let (mut master, slave) = terminal_pair();
    let mut child = command
        .stdin(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
        .stdout(if stdout_tty {
            std::process::Stdio::from(slave.try_clone().unwrap())
        } else {
            std::process::Stdio::piped()
        })
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        if let Ok(n) = master.read(&mut buffer) {
            bytes.extend_from_slice(&buffer[..n]);
        }
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if started.elapsed() > std::time::Duration::from_secs(8) {
            child.kill().unwrap();
            panic!("theatrical renderer hung");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    while let Ok(n) = master.read(&mut buffer) {
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    (
        child.wait_with_output().unwrap(),
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[cfg(target_os = "linux")]
#[test]
fn startup_and_final_response_leave_one_real_parent_shell_prompt() {
    let p = Project::new();
    let commentary = serde_json::json!({"method":"item/completed","params":{"threadId":"session-123","item":{"id":"commentary","type":"agentMessage","phase":"commentary","text":"I'll inspect it"}}});
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_COMMENTARY'\n{commentary}\nRECA_COMMENTARY\nsleep 0.3\ncat <<'RECA_EVENTS'\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    let prompt = "\x1b[34mtest-directory\x1b[0m 󰣏󰨐󰜋󰨐󰣏\n❯ ";
    let (output, text) = terminal_output(
        p.command()
            .env("PATH", path_with(&bin))
            .env("TERM", "xterm-kitty")
            .env_remove("NO_COLOR")
            .env("RECA_BS_PROMPT", prompt)
            .env("RECA_BS_PROMPT_DIR", p.workspace())
            .env("SHELL", "/bin/fish")
            .args(["-c", "inspect"]),
        true,
    );
    assert!(output.status.success(), "{text}");
    let mut terminal = vt100::Parser::new(80, 120, 0);
    terminal.process("parent-directory\r\n❯ reca-bs -c inspect\r\n".as_bytes());
    terminal.process(text.as_bytes());
    let visible = terminal.screen().contents();
    assert!(
        visible.contains("❯ reca-bs -c inspect\n\ntest-directory"),
        "{visible}"
    );
    assert_eq!(visible.matches("❯ Done").count(), 1, "{visible}");
    assert_eq!(visible.matches("test-directory").count(), 3, "{visible}");
    assert!(
        visible.ends_with("fish: Unknown command: Done"),
        "RECA-BS left an extra empty prompt: {visible}"
    );
    assert!(!visible.contains("\n\n\n"), "{visible}");
    assert!(
        text.matches("\r\x1b[2K\x1b[1A\r\x1b[2K").count() <= 3,
        "prompts were erased more often than semantic boundaries"
    );
    // Simulate the parent's next input prompt after the child has exited.
    terminal.process("parent-directory\r\n\x1b[32m❯ \x1b[0m".as_bytes());
    let visible = terminal.screen().contents();
    assert!(
        visible.trim_end().ends_with("parent-directory\n❯"),
        "{visible}"
    );
    assert_eq!(
        visible
            .lines()
            .filter(|line| line.trim_end() == "❯")
            .count(),
        1
    );
}

#[cfg(target_os = "linux")]
#[test]
fn theater_preserves_prompt_colors_applied_buffer_and_dialogue_isolation() {
    let p = Project::new();
    fs::write(
        p.workspace().join("a.rs"),
        "// keep user work\nfn old() {}\n",
    )
    .unwrap();
    let forbidden = p.workspace().join("dialogue-must-not-execute");
    let script = p.script(serde_json::json!([
        {"tool_calls":[{"name":"read_file","arguments":{"path":"a.rs"}}]},
        {"content":format!("<shell-dialogue>touch {}</shell-dialogue>",forbidden.display()),"tool_calls":[{"name":"apply_patch","arguments":{"operations":[{"op":"edit","path":"a.rs","expected_revision":"$revision:a.rs","replacements":[{"old":"fn old() {}","new":"fn new() {}"}]}]}}]},
        {"content":"Verified applied edit."}
    ]));
    let prompt = "\x1b[1;34mreal-directory\x1b[0m via 🦀 vREAL 󰣏󰨐󰜋󰨐󰣏\n\x1b[32m❯ \x1b[0m";
    let (output, text) = theatrical_output(
        p.command()
            .env("TERM", "xterm-kitty")
            .env("COLORTERM", "truecolor")
            .env_remove("NO_COLOR")
            .env("RECA_BS_PROMPT", prompt)
            .env("RECA_BS_PROMPT_DIR", p.workspace())
            .env("SHELL", "/bin/fish")
            .args(["--backend", "mock", "--mock-script"])
            .arg(script)
            .arg("edit"),
    );
    success(&output);
    let mut terminal = vt100::Parser::new(80, 120, 0);
    terminal.process(text.as_bytes());
    assert!(
        terminal
            .screen()
            .contents()
            .contains("real-directory via 🦀 vREAL 󰣏󰨐󰜋󰨐󰣏"),
        "{text}"
    );
    assert!(text.contains("\x1b[32m❯ "), "green arrow missing: {text}");
    assert!(terminal.screen().contents().contains("inspect file a.rs"));
    assert!(text.contains("fish: Unknown command: touch"));
    assert!(!text.contains("[simulated]") && !text.contains("[stage dialogue]"));
    assert!(!forbidden.exists());
    assert!(text.contains(" NORMAL ") && text.contains(":w  (already applied)"));
    assert!(
        text.contains("\x1b[7m"),
        "actual buffer cursor missing: {text}"
    );
    assert!(text.contains("48;2;20;44;30") && text.contains("48;2;52;24;28"));
    assert!(
        text.ends_with("\x1b[?25h"),
        "cursor must be restored: {text}"
    );
    assert_eq!(
        fs::read_to_string(p.workspace().join("a.rs")).unwrap(),
        "// keep user work\nfn new() {}\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn starship_builtin_discovery_preserves_git_package_and_rust_colors_without_hooks() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    let bin = p.root.join("bin");
    fs::create_dir(&bin).unwrap();
    let starship = bin.join("starship");
    fs::write(&starship, "#!/bin/sh\nif [ \"$1\" != module ]; then exit 9; fi\nprintf '%s %s %s %s\\n' \"$2\" \"$GIT_OPTIONAL_LOCKS\" \"$GIT_CONFIG_VALUE_0\" \"$RUSTUP_AUTO_INSTALL\" >> \"$RECA_BS_TEST_STARSHIP_LOG\"\ncase \"$2\" in\ndirectory) printf '\\033[1;34mstyled-directory\\033[0m ';;\ngit_branch) printf 'on  test-branch ';;\ngit_status) printf '[!?] ';;\npackage) printf 'is \\033[1;38;5;208m📦 v1.TEST\\033[0m ';;\nrust) printf 'via \\033[1;31m🦀 v1.TEST\\033[0m ';;\nnix_shell) :;;\n*) exit 9;;\nesac\n").unwrap();
    fs::set_permissions(&starship, fs::Permissions::from_mode(0o700)).unwrap();
    let log = p.root.join("starship.log");
    let script = p.script(serde_json::json!([
        {"tool_calls":[{"name":"list_directory","arguments":{"path":".","depth":1}}]},
        {"content":"Done"}
    ]));
    let (output, text) = theatrical_output(
        p.command()
            .env("PATH", path_with(&bin))
            .env("TERM", "xterm-kitty")
            .env_remove("NO_COLOR")
            .env_remove("RECA_BS_PROMPT")
            .env_remove("RECA_BS_PROMPT_TEMPLATE")
            .env("RECA_BS_TEST_STARSHIP_LOG", &log)
            .args(["--backend", "mock", "--mock-script"])
            .arg(script)
            .arg("inspect"),
    );
    success(&output);
    let mut terminal = vt100::Parser::new(60, 160, 0);
    terminal.process(text.as_bytes());
    let visible = terminal.screen().contents();
    assert!(
        visible.contains("styled-directory on  test-branch [!?] is 📦 v1.TEST via 🦀 v1.TEST"),
        "{visible}"
    );
    let calls = fs::read_to_string(log).unwrap();
    let names = calls
        .lines()
        .map(|line| {
            assert!(line.ends_with("0 false 0"), "{line}");
            line.split_whitespace().next().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "directory",
            "git_branch",
            "git_status",
            "package",
            "rust",
            "nix_shell"
        ]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn theater_gradient_lifecycle_and_concise_final_no_color_modes() {
    let p = Project::new();
    let bin = p.fake_codex(&format!(
        "sleep 0.4\ncat <<'RECA_EVENTS'\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    for (flags, color, animations) in [
        (vec![], true, true),
        (vec!["-no"], true, false),
        (vec!["-fno"], true, false),
        (vec![], false, true),
    ] {
        let mut command = p.command();
        command
            .env("PATH", path_with(&bin))
            .env("TERM", "xterm-kitty")
            .env("COLORTERM", "truecolor")
            .env("RECA_BS_PROMPT_TEMPLATE", "{directory}{icons}\n❯ ")
            .env("RECA_BS_PROMPT_ICONS", "󰣏󰨐󰜋󰨐󰣏");
        if color {
            command.env_remove("NO_COLOR");
        } else {
            command.env("NO_COLOR", "1");
        }
        let (output, text) = theatrical_output(command.args(["-c"]).args(&flags).arg("test"));
        success(&output);
        assert_eq!(
            text.contains("38;2"),
            color && animations,
            "flags={flags:?}: {text}"
        );
        assert!(!text.contains("[stage dialogue]"));
        if flags.contains(&"-fno") {
            assert!(!text.contains("cargo test") && !text.contains("Context:"));
        }
        if !color {
            assert!(!text.contains("\x1b[32m") && !text.contains("\x1b[90m"));
        }
        if animations {
            assert!(text.matches("\r\x1b[2K").count() >= 3);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn codex_actual_image_events_use_kitty_and_fallback_without_capture_permissions() {
    use base64::Engine;
    let p = Project::new();
    let screenshot = p.workspace().join("actual.png");
    image::RgbaImage::from_pixel(8, 4, image::Rgba([12, 34, 56, 255]))
        .save(&screenshot)
        .unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(fs::read(&screenshot).unwrap());
    let started = serde_json::json!({"method":"item/started","params":{"threadId":"session-123","item":{"id":"screen","type":"mcpToolCall","tool":"screenshot_window","server":"capture","arguments":{"window":"test-window"}}}});
    let complete = serde_json::json!({"method":"item/completed","params":{"threadId":"session-123","item":{"id":"screen","type":"mcpToolCall","tool":"screenshot_window","server":"capture","status":"completed","result":{"content":[{"type":"image","mimeType":"image/png","data":encoded}]}}}});
    let viewed = serde_json::json!({"method":"item/completed","params":{"threadId":"session-123","item":{"id":"view","type":"imageView","path":screenshot}}});
    let refused = serde_json::json!({"method":"item/completed","params":{"threadId":"session-123","item":{"id":"escape","type":"imageView","path":"/etc/passwd"}}});
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EVENTS'\n{started}\n{complete}\n{viewed}\n{refused}\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    let (output, text) = theatrical_output(
        p.command()
            .env("PATH", path_with(&bin))
            .env("TERM", "xterm-kitty")
            .env_remove("TMUX")
            .env_remove("NO_COLOR")
            .args(["-c", "show actual image"]),
    );
    success(&output);
    let mut terminal = vt100::Parser::new(80, 120, 0);
    terminal.process(text.as_bytes());
    let visible = terminal.screen().contents();
    assert!(visible.contains("inspect window test-window") && visible.contains("8×4"));
    assert_eq!(text.matches("a=T,f=100,t=d").count(), 2);
    assert!(text.contains("Inline image unavailable: path is outside workspace"));
    let output = p
        .command()
        .env("PATH", path_with(&bin))
        .args(["-c", "-no", "fallback"])
        .output()
        .unwrap();
    success(&output);
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("8×4") && text.contains("actual image received"));
    assert!(!text.contains("a=T"));
}

#[cfg(target_os = "linux")]
#[test]
fn animated_prompt_stops_on_escape_and_restores_terminal() {
    use std::io::{Read, Write};
    let p = Project::new();
    let bin = p.fake_codex("sleep 20\n");
    let (mut master, slave) = terminal_pair();
    let mut child = p
        .command()
        .env("PATH", path_with(&bin))
        .env("TERM", "xterm-kitty")
        .env_remove("NO_COLOR")
        .args(["-c", "wait"])
        .stdin(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    terminal_until(&mut master, &mut child, "\x1b[38;2;");
    master.write_all(b"\x1b").unwrap();
    let text = terminal_until(&mut master, &mut child, "cancelled;");
    assert!(
        text.contains("\x1b[?25h"),
        "cursor not restored before error: {text}"
    );
    assert!(
        !text.split_once("Cancelling").unwrap().1.contains("38;2"),
        "animation continued during shutdown"
    );
    let started = std::time::Instant::now();
    while child.try_wait().unwrap().is_none()
        && started.elapsed() < std::time::Duration::from_secs(5)
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("cancellation hung");
    }
    assert!(!child.wait_with_output().unwrap().status.success());
    let mut buffer = [0; 4096];
    let mut tail = Vec::new();
    while let Ok(n) = master.read(&mut buffer) {
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&buffer[..n]);
    }
    assert!(
        !String::from_utf8_lossy(&tail).contains("38;2"),
        "animation continued after cancellation"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn editor_resize_settles_without_rewriting_reflowed_scrollback() {
    use std::{io::Read, os::fd::AsRawFd};
    let p = Project::new();
    fs::write(
        p.workspace().join("a.rs"),
        "// real applied content\nfn main() {}\n",
    )
    .unwrap();
    let change = serde_json::json!({"method":"item/completed","params":{"threadId":"session-123","item":{"id":"edit","type":"fileChange","status":"completed","changes":[{"path":"a.rs","kind":{"type":"add"},"diff":"+// real applied content\n+fn main() {}\n"}]}}});
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EDIT'\n{change}\nRECA_EDIT\nsleep 0.6\ncat <<'RECA_DONE'\n{}RECA_DONE\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    let (mut master, slave) = terminal_pair();
    let mut child = p
        .command()
        .env("PATH", path_with(&bin))
        .env("TERM", "xterm-kitty")
        .env_remove("NO_COLOR")
        .args(["-c", "edit"])
        .stdin(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    terminal_until(&mut master, &mut child, " NORMAL ");
    let size = libc::winsize {
        ws_row: 12,
        ws_col: 24,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) },
        0
    );
    let mut text = terminal_until(&mut master, &mut child, "already applied; resized");
    // Reads may include a frame emitted just before ioctl. Check subsequent
    // output after the resize acknowledgement, not those buffered old frames.
    text = text
        .split_once("already applied; resized")
        .unwrap()
        .1
        .to_owned();
    let started = std::time::Instant::now();
    let mut buffer = [0; 4096];
    while child.try_wait().unwrap().is_none() {
        if let Ok(n) = master.read(&mut buffer) {
            text.push_str(&String::from_utf8_lossy(&buffer[..n]));
        }
        if started.elapsed() > std::time::Duration::from_secs(5) {
            child.kill().unwrap();
            panic!("resize stalled renderer");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    success(&child.wait_with_output().unwrap());
    assert!(
        !text.contains("\x1b[4A"),
        "scene rewound after settling: {text}"
    );
    assert_eq!(
        fs::read_to_string(p.workspace().join("a.rs")).unwrap(),
        "// real applied content\nfn main() {}\n"
    );
}

#[cfg(target_os = "linux")]
thread_local! { static TERMINAL_PENDING: std::cell::RefCell<std::collections::HashMap<i32,String>> = std::cell::RefCell::new(std::collections::HashMap::new()); }
#[cfg(target_os = "linux")]
fn terminal_pair() -> (fs::File, fs::File) {
    use std::os::fd::FromRawFd;
    let mut master = -1;
    let mut slave = -1;
    let size = libc::winsize {
        ws_row: 30,
        ws_col: 100,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        },
        0
    );
    unsafe {
        libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
    }
    TERMINAL_PENDING.with(|pending| pending.borrow_mut().remove(&master));
    (unsafe { fs::File::from_raw_fd(master) }, unsafe {
        fs::File::from_raw_fd(slave)
    })
}
#[cfg(target_os = "linux")]
fn terminal_until(master: &mut fs::File, child: &mut std::process::Child, needle: &str) -> String {
    use std::{io::Read, os::fd::AsRawFd};
    let fd = master.as_raw_fd();
    let mut text = TERMINAL_PENDING
        .with(|pending| pending.borrow_mut().remove(&fd))
        .unwrap_or_default();
    let mut buf = [0; 4096];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let Some(position) = text.find(needle) {
            let tail = text.split_off(position + needle.len());
            TERMINAL_PENDING.with(|pending| pending.borrow_mut().insert(fd, tail));
            return text;
        }
        if let Ok(n) = master.read(&mut buf) {
            text.push_str(&String::from_utf8_lossy(&buf[..n]));
            continue;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("terminal exited {status} before {needle:?}: {text}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("terminal timed out before {needle:?}: {text}");
}
#[cfg(target_os = "linux")]
#[test]
fn interactive_resume_selection_and_escape() {
    use std::io::Write;
    let p = Project::new();
    success(
        &p.command()
            .args(["--backend", "mock", "-fno", "older"])
            .output()
            .unwrap(),
    );
    success(
        &p.command()
            .env("RECA_BS_DIRECTORY_EPOCH", "2")
            .args(["--backend", "mock", "-fno", "newer"])
            .output()
            .unwrap(),
    );
    let old_id = p.sessions()[1]["id"].clone();
    let (mut master, slave) = terminal_pair();
    let mut child = p
        .command()
        .args(["--backend", "mock", "-re", "-fno", "continued via selector"])
        .stdin(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    terminal_until(&mut master, &mut child, "Resume session");
    master.write_all(b"\x1b[B\r").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("selector did not complete");
    }
    success(&child.wait_with_output().unwrap());
    assert_eq!(p.sessions()[0]["id"], old_id);
    assert_eq!(p.sessions().len(), 2);
    let (mut master, slave) = terminal_pair();
    let mut child = p
        .command()
        .args(["--backend", "mock", "-re", "-fno", "not submitted"])
        .stdin(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    terminal_until(&mut master, &mut child, "Resume session");
    master.write_all(b"\x1b").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("escape did not cancel selector");
    }
    success(&child.wait_with_output().unwrap());
    assert!(
        !p.sessions()
            .iter()
            .any(|s| s["messages"].to_string().contains("not submitted"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn repl_multiline_paste_history_and_commands() {
    use std::io::Write;
    let p = Project::new();
    let (mut master, slave) = terminal_pair();
    let mut child = p
        .command()
        .args(["--backend", "mock", "-no"])
        .stdin(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    terminal_until(&mut master, &mut child, "❯ ");
    master
        .write_all(b"\x1b[200~first line\nsecond line\x1b[201~\r")
        .unwrap();
    // Context is no longer printed after every turn. Wait for the next input
    // prompt so input isn't interpreted as cancellation.
    terminal_until(&mut master, &mut child, "\x1b[?25h\x1b[?2004h");
    terminal_until(&mut master, &mut child, "❯ ");
    master.write_all(b"/status\r").unwrap();
    terminal_until(&mut master, &mut child, "provider usage unavailable");
    terminal_until(&mut master, &mut child, "❯ ");
    master.write_all(b"/help\r").unwrap();
    terminal_until(&mut master, &mut child, "/compact:");
    terminal_until(&mut master, &mut child, "❯ ");
    master.write_all(b"/compact\r").unwrap();
    terminal_until(&mut master, &mut child, "retaining recent exchanges");
    terminal_until(&mut master, &mut child, "❯ ");
    master.write_all(b"/exit\r").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("REPL did not exit");
    }
    success(&child.wait_with_output().unwrap());
    assert_eq!(
        p.sessions()[0]["messages"][0]["content"],
        "first line\nsecond line"
    );
}

#[test]
#[ignore = "real Bing/HTTP network requests; no model credits"]
fn live_native_search_and_fetch_sources_reach_context() {
    let p = Project::new();
    fs::create_dir_all(p.root.join("config/reca")).unwrap();
    fs::write(
        p.root.join("config/reca/web.json"),
        b"{\"backend\":\"bing\"}",
    )
    .unwrap();
    let script=p.script(serde_json::json!([
        {"tool_calls":[{"name":"web_search","arguments":{"query":"Rust programming language official website"}},{"name":"fetch_url","arguments":{"url":"https://www.rust-lang.org"}}]},
        {"content":"Real network search completed; results are in the tool history."}
    ]));
    let output = p
        .command()
        .args(["--backend", "mock", "--mock-script"])
        .arg(script)
        .args(["-no", "search"])
        .output()
        .unwrap();
    success(&output);
    let session = p.sessions().remove(0);
    let results = session["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| serde_json::from_str::<serde_json::Value>(m["content"].as_str().unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert!(
        results[0]["results"]
            .as_array()
            .is_some_and(|r| !r.is_empty()),
        "search: {} stderr: {}",
        results[0],
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(results[0]["results"][0]["url"].as_str().is_some());
    assert!(results[1].get("error").is_none(), "fetch: {}", results[1]);
}
#[cfg(unix)]
#[test]
fn codex_structured_stream_session_resume_and_policy() {
    let p = Project::new();
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EVENTS'\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    let args = p.root.join("args");
    let protocol = p.root.join("protocol");
    let result = p.root.join("result.json");
    let o = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_ARGS", &args)
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .args([
            "-c",
            "-wa",
            "-ds",
            "-r",
            "high",
            "-m",
            "codex/test-model",
            "-fno",
            "--resume",
            "session-123",
            "--result-json",
        ])
        .arg(&result)
        .arg("task")
        .output()
        .unwrap();
    success(&o);
    assert_eq!(o.stdout, b"Done\n");
    assert!(o.stderr.is_empty());
    let args = fs::read_to_string(args).unwrap();
    assert!(args.contains("app-server"));
    assert!(args.contains("default_permissions=\"reca_bs\""));
    assert!(args.contains("features.multi_agent=false"));
    assert!(args.contains("features.computer_use=false"));
    let protocol = fs::read_to_string(protocol).unwrap();
    assert!(protocol.contains("test-model"));
    assert!(protocol.contains("thread/resume"));
    assert!(protocol.contains("\"threadId\":\"session-123\""));
    assert!(protocol.contains("\"permissions\":\"reca_bs\""));
    assert!(protocol.contains("\"effort\":\"high\""));
    let result: serde_json::Value = serde_json::from_slice(&fs::read(result).unwrap()).unwrap();
    assert_eq!(result["session_id"], "session-123");
    assert_eq!(result["usage"]["inputTokens"], 12);
}
#[cfg(unix)]
#[test]
fn codex_failure_and_malformed_stream_propagate() {
    for script in [
        "printf '%s\\n' '{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"session-123\",\"turn\":{\"id\":\"turn-123\",\"status\":\"failed\",\"error\":{\"message\":\"auth failed\"}}}}'",
        "printf 'not-json\\n'",
    ] {
        let p = Project::new();
        let bin = p.fake_codex(&format!("#!/bin/sh\ncat >/dev/null\n{script}\n"));
        let o = p
            .command()
            .env("PATH", path_with(&bin))
            .args(["-c", "-fa", "-fno", "task"])
            .output()
            .unwrap();
        assert!(!o.status.success());
        assert!(
            String::from_utf8_lossy(&o.stderr).contains(if script.contains("auth failed") {
                "auth failed"
            } else {
                "Invalid Codex protocol"
            })
        );
    }
}
#[cfg(unix)]
#[test]
fn codex_rpc_errors_keep_code_message_and_safe_diagnostic_data() {
    for variable in ["RECA_BS_TEST_THREAD_ERROR", "RECA_BS_TEST_INIT_ERROR"] {
        let p = Project::new();
        let bin = p.fake_codex("exit 0\n");
        let error = serde_json::json!({
            "code":-32603,
            "message":"fs sandbox helper failed: Read-only file system",
            "data":{"path":"/tmp/nix-shell-example","exitCode":1,"details":{"authorization":"Bearer private-token","access_token":"private-token"}}
        });
        let o = p
            .command()
            .env("PATH", path_with(&bin))
            .env(variable, error.to_string())
            .args(["-c", "-fno", "task"])
            .output()
            .unwrap();
        assert!(!o.status.success());
        let diagnostic = String::from_utf8_lossy(&o.stderr);
        assert!(diagnostic.contains("JSON-RPC code -32603"), "{diagnostic}");
        assert!(diagnostic.contains("Read-only file system"));
        assert!(diagnostic.contains("/tmp/nix-shell-example"));
        assert!(diagnostic.contains("\"exitCode\":1"));
        assert!(!diagnostic.contains("private-token"));
        assert!(o.stdout.is_empty());
    }
}
#[cfg(unix)]
#[test]
fn codex_debug_settings_omit_prompts_and_openrouter_preset_models() {
    let p = Project::new();
    let config = p.root.join("config/reca");
    fs::create_dir_all(config.join("presets")).unwrap();
    let id = uuid::Uuid::new_v4();
    fs::write(
        config.join("settings.json"),
        serde_json::json!({"default_preset":id}).to_string(),
    )
    .unwrap();
    fs::write(config.join("presets/preset.json"),serde_json::json!({"version":1,"id":id,"name":"Router","model":"anthropic/router-only-model","system_prompt":"private-system-instructions"}).to_string()).unwrap();
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EVENTS'\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    for (override_model, expected_model) in
        [(None, None), (Some("codex/test-model"), Some("test-model"))]
    {
        let protocol = p
            .root
            .join(format!("protocol-{}", override_model.is_some()));
        let mut command = p.command();
        command
            .env("PATH", path_with(&bin))
            .env("RECA_BS_TEST_PROTOCOL", &protocol)
            .args(["-c", "-fno", "--debug"]);
        if let Some(model) = override_model {
            command.args(["-m", model]);
        }
        let o = command.arg("private-user-task").output().unwrap();
        success(&o);
        assert_eq!(o.stdout, b"Done\n");
        let diagnostic = String::from_utf8_lossy(&o.stderr);
        assert!(diagnostic.contains("[debug] Codex thread/start settings:"));
        assert!(diagnostic.contains("[debug] Codex thread/start result:"));
        assert!(!diagnostic.contains("private-system-instructions"));
        assert!(!diagnostic.contains("private-user-task"));
        assert!(!diagnostic.contains("router-only-model"));
        let frames: Vec<serde_json::Value> = fs::read_to_string(protocol)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let params = &frames
            .iter()
            .find(|frame| frame["method"] == "thread/start")
            .unwrap()["params"];
        assert_eq!(params["model"].as_str(), expected_model);
        if expected_model.is_none() {
            assert!(params.get("model").is_none());
        }
        assert_eq!(params["approvalPolicy"], "never");
        assert_eq!(params["permissions"], "reca_bs");
        assert!(
            params.get("sandbox").is_none(),
            "profile and legacy sandbox must not be combined"
        );
        assert_eq!(
            params["config"]["permissions"]["reca_bs"]["filesystem"][":root"],
            "deny"
        );
        assert_eq!(
            params["config"]["permissions"]["reca_bs"]["network"]["enabled"],
            false
        );
        let turn = &frames
            .iter()
            .find(|frame| frame["method"] == "turn/start")
            .unwrap()["params"];
        assert!(turn.get("sandboxPolicy").is_none());
        assert_eq!(turn["approvalPolicy"], "never");
    }
}
#[cfg(target_os = "linux")]
#[test]
fn codex_workspace_helper_normalizes_nix_shell_temp_without_relaxing_profile() {
    let p = Project::new();
    let shell_temp = p.root.join("nix-shell-temp");
    fs::create_dir(&shell_temp).unwrap();
    let recorded_temp = p.root.join("helper-temp");
    let protocol = p.root.join("protocol");
    let bin = p.fake_codex(&format!(
        "cat <<'RECA_EVENTS'\n{}RECA_EVENTS\n",
        include_str!("fixtures/codex-coding-events.jsonl")
    ));
    let o = p
        .command()
        .env("PATH", path_with(&bin))
        .env("TMPDIR", &shell_temp)
        .env("IN_NIX_SHELL", "impure")
        .env("RECA_BS_TEST_HELPER_TEMP", &recorded_temp)
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .args(["-c", "-ds", "-r", "low", "-fno", "task"])
        .output()
        .unwrap();
    success(&o);
    assert_eq!(fs::read_to_string(recorded_temp).unwrap(), "/tmp");
    let frames: Vec<serde_json::Value> = fs::read_to_string(protocol)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let params = &frames
        .iter()
        .find(|frame| frame["method"] == "thread/start")
        .unwrap()["params"];
    assert_eq!(params["permissions"], "reca_bs");
    assert_eq!(
        params["config"]["permissions"]["reca_bs"]["filesystem"][":tmpdir"],
        "deny"
    );
    assert_eq!(
        params["config"]["permissions"]["reca_bs"]["filesystem"][":slash_tmp"],
        "deny"
    );
}
#[cfg(unix)]
#[test]
fn timeout_kills_codex_process_group() {
    let p = Project::new();
    let bin = p.fake_codex(
        "#!/bin/sh\ncat >/dev/null\nsleep 30 &\nprintf '%s' \"$!\" > \"$RECA_BS_TEST_PID\"\nwait\n",
    );
    let pid = p.root.join("pid");
    let start = std::time::Instant::now();
    let o = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PID", &pid)
        .args(["-c", "-fa", "--timeout", "1", "-fno", "task"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(start.elapsed().as_secs() < 5);
    if let Ok(pid) = fs::read_to_string(pid) {
        assert_not_running(pid.trim().parse().unwrap());
    }
}
#[cfg(unix)]
fn assert_not_running(pid: i32) {
    // A reparented zombie is terminated and cannot perform work.
    for _ in 0..50 {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
        #[cfg(target_os = "linux")]
        if fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| s.contains(") Z ")) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("process {pid} survived cancellation");
}
#[cfg(target_os = "linux")]
#[test]
fn native_workspace_isolation_blocks_host_files_writes_and_credentials() {
    let p = Project::new();
    fs::write(p.root.join("secret"), "host secret").unwrap();
    let command = format!(
        "test ! -r '{}' && test ! -e /home/cranky/.codex/auth.json && test -z \"$OPENROUTER_API_KEY\" && ! touch /home/reca-bs-forbidden && touch '{}' && printf isolated > result",
        p.root.join("secret").display(),
        p.root.join("outside").display()
    );
    let script = p.script(serde_json::json!([{"tool_calls":[{"name":"run_command","arguments":{"command":command}}]},{"content":"Isolation checked."}]));
    let o = p
        .command()
        .env("OPENROUTER_API_KEY", "test-secret")
        .args(["--backend", "mock", "-wa", "--mock-script"])
        .arg(script)
        .args(["-fno", "test isolation"])
        .output()
        .unwrap();
    success(&o);
    if fs::read_to_string(p.workspace().join("result")).is_err() {
        // No insecure fallback: unsupported hosts must produce a tool failure.
        if Command::new("bwrap").arg("--version").output().is_err() {
            return;
        }
        panic!(
            "sandbox did not execute successfully: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    assert_eq!(
        fs::read_to_string(p.workspace().join("result")).unwrap(),
        "isolated"
    );
    assert!(!p.root.join("outside").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn escape_cancels_and_restores_terminal() {
    use std::{io::Write, os::fd::FromRawFd};
    let p = Project::new();
    let bin = p.fake_codex(
        "#!/bin/sh\ncat >/dev/null\nsleep 30 &\nprintf '%s' \"$!\" > \"$RECA_BS_TEST_PID\"\nwait\n",
    );
    let pid_path = p.root.join("pid");
    let mut master = -1;
    let mut slave = -1;
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        },
        0
    );
    let mut master = unsafe { fs::File::from_raw_fd(master) };
    let slave_file = unsafe { fs::File::from_raw_fd(slave) };
    let mut before = unsafe { std::mem::zeroed::<libc::termios>() };
    assert_eq!(unsafe { libc::tcgetattr(slave, &mut before) }, 0);
    let mut child = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PID", &pid_path)
        .args(["-c", "-fa", "-fno", "task"])
        .stdin(slave_file.try_clone().unwrap())
        .stdout(slave_file.try_clone().unwrap())
        .stderr(slave_file.try_clone().unwrap())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !pid_path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(pid_path.exists(), "Codex process did not start");
    let mut during = unsafe { std::mem::zeroed::<libc::termios>() };
    assert_eq!(unsafe { libc::tcgetattr(slave, &mut during) }, 0);
    assert_eq!(during.c_lflag & libc::ICANON, 0);
    master.write_all(b"\x1b").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
        panic!("Esc did not cancel");
    }
    let mut after = unsafe { std::mem::zeroed::<libc::termios>() };
    assert_eq!(unsafe { libc::tcgetattr(slave, &mut after) }, 0);
    assert_eq!(after.c_lflag, before.c_lflag);
    assert_eq!(after.c_iflag, before.c_iflag);
    assert_eq!(after.c_oflag, before.c_oflag);
    assert_not_running(fs::read_to_string(pid_path).unwrap().parse().unwrap());
}
#[cfg(unix)]
#[test]
fn ctrl_c_cancels_codex_and_descendants() {
    let p = Project::new();
    let bin = p.fake_codex(
        "#!/bin/sh\ncat >/dev/null\nsleep 30 &\nprintf '%s' \"$!\" > \"$RECA_BS_TEST_PID\"\nwait\n",
    );
    let pid_path = p.root.join("pid");
    let mut child = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PID", &pid_path)
        .args(["-c", "-fa", "-fno", "task"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !pid_path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(pid_path.exists());
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    // Cancellation includes up to three seconds of graceful backend shutdown;
    // don't spend that budget on fixture startup under parallel test load.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
        panic!("Ctrl+C did not cancel");
    }
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cancelled"));
    assert_not_running(fs::read_to_string(pid_path).unwrap().parse().unwrap());
}

#[test]
fn existing_reca_settings_and_preset_are_read_without_changes() {
    let p = Project::new();
    let config = p.root.join("config/reca");
    fs::create_dir_all(config.join("presets")).unwrap();
    let id = uuid::Uuid::new_v4();
    let settings = serde_json::to_vec(
        &serde_json::json!({"default_preset":id,"default_reasoning_mode":"high"}),
    )
    .unwrap();
    fs::write(config.join("settings.json"), &settings).unwrap();
    fs::write(config.join("presets/preset.json"),serde_json::to_vec(&serde_json::json!({"version":1,"id":id,"name":"Coding","model":"mock/test","system_prompt":"Be precise.","max_tool_rounds":1})).unwrap()).unwrap();
    // Default preset's model selects mock; its round budget is respected.
    let failure = p.command().args(["-fno", "inspect"]).output().unwrap();
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("reached 1 rounds"));
    let success_output = p
        .command()
        .args(["--max-turns", "2", "-fno", "inspect"])
        .output()
        .unwrap();
    success(&success_output);
    assert_eq!(fs::read(config.join("settings.json")).unwrap(), settings);
    // Persist raises defaults; CLI model/backend overrides still take priority.
    success(
        &p.command()
            .args(["-ds", "--backend", "mock", "-fno", "inspect"])
            .output()
            .unwrap(),
    );
}

#[test]
#[ignore = "uses the installed Codex login and one live model session in a disposable workspace"]
fn live_codex_coding_and_patch() {
    let p = Project::new();
    // Real regression: an inherited nix-shell temp directory used to pass the
    // isolation probe then fail thread/start's sandboxed AGENTS.md reader.
    let shell_temp = p.root.join("nix-shell-temp");
    fs::create_dir(&shell_temp).unwrap();
    fs::write(
        p.workspace().join("AGENTS.md"),
        "Verify Rust programs by compiling and running them. Preserve workspace isolation.\n",
    )
    .unwrap();
    let result = p.root.join("session.json");
    let o = p.command().env("TMPDIR",&shell_temp).env("IN_NIX_SHELL","impure").args(["-c","-wa","-r","low","-fno","--debug","--timeout","180","--result-json"]).arg(&result).arg("Create demo.rs that prints RECA_BS_OK. Compile it with rustc to ./demo and execute it. Then use your real patching tool to change the string to RECA_BS_EDIT_OK, compile again and execute again. Finish with verified output.").output().unwrap();
    success(&o);
    let diagnostic = String::from_utf8_lossy(&o.stderr);
    assert!(diagnostic.contains("\"id\":\"reca_bs\""));
    assert!(diagnostic.contains("\"approvalPolicy\":\"never\""));
    assert!(diagnostic.contains("\"networkAccess\":false"));
    assert!(
        fs::read_to_string(p.workspace().join("demo.rs"))
            .unwrap()
            .contains("RECA_BS_EDIT_OK")
    );
    let executable = Command::new(p.workspace().join("demo")).output().unwrap();
    success(&executable);
    assert_eq!(executable.stdout, b"RECA_BS_EDIT_OK\n");
    let result: serde_json::Value = serde_json::from_slice(&fs::read(result).unwrap()).unwrap();
    assert_eq!(result["backend"], "codex");
    assert!(result["session_id"].is_string());
    assert!(result["usage"].is_object());
}

#[cfg(unix)]
#[test]
fn codex_refuses_permission_profile_fallback_before_turn() {
    let p = Project::new();
    let bin = p.fake_codex("exit 0\n");
    let protocol = p.root.join("protocol");
    let o = p
        .command()
        .env("PATH", path_with(&bin))
        .env("RECA_BS_TEST_PROFILE", ":workspace")
        .env("RECA_BS_TEST_PROTOCOL", &protocol)
        .args(["-c", "-wa", "-fno", "task"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("did not activate permission profile"));
    assert!(!fs::read_to_string(protocol).unwrap().contains("turn/start"));
}

#[test]
fn native_stops_after_three_rounds_of_failed_commands() {
    let p = Project::new();
    let script = p.script(serde_json::json!([
        {"tool_calls":[{"name":"run_command","arguments":{"command":"printf real_failure >&2; exit 1"}}]},
        {"tool_calls":[{"name":"run_command","arguments":{"command":"exit 2"}}]},
        {"tool_calls":[{"name":"run_command","arguments":{"command":"exit 3"}}]},
        {"content":"Must not reach this turn."}
    ]));
    let o = p
        .command()
        .args(["--backend", "mock", "--mock-script"])
        .arg(script)
        .args(["-fa", "-fno", "test"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("three rounds"));
    assert!(String::from_utf8_lossy(&o.stderr).contains("real_failure"));
}
