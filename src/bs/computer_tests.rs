use super::*;
use std::{fs, path::PathBuf};

fn config(directory: PathBuf) -> Config {
    Config {
        backend: super::super::cli::Backend::Mock,
        model: Some("mock/test".into()),
        reasoning: crate::app::ReasoningMode::Default,
        workspace: directory,
        full_access: true,
        persist: false,
        max_turns: 16,
        timeout_seconds: 60,
        command_timeout_seconds: 10,
        max_context_bytes: 512 * 1024,
        system_prompt: String::new(),
        debug: false,
        web_search: false,
        search_config: Default::default(),
        compact: false,
        compact_threshold: 0.8,
        context_tokens: 128000,
        keep_recent_turns: 2,
        presentation: Default::default(),
        computer_access: Access::Control,
        computer_limits: Default::default(),
        computer_approvals: None,
        test_provider_url: None,
    }
}

#[test]
fn workspace_mode_cannot_grant_desktop_access() {
    let mut config = config(std::env::temp_dir());
    config.full_access = false;
    assert!(
        Computer::new(&config)
            .err()
            .unwrap()
            .to_string()
            .contains("workspace")
    );
    config.full_access = true;
    config.computer_access = Access::Off;
    assert!(Computer::new(&config).is_err());
}

#[test]
fn invalid_limits_fail_closed() {
    let limits = Limits {
        max_actions: 0,
        ..Default::default()
    };
    assert!(limits.validate().is_err());
    assert!(Limits::default().validate().is_ok());
}

fn isolated(access: Access) -> Computer {
    Computer {
        access,
        limits: Default::default(),
        approvals: None,
        started: Instant::now(),
        actions: 0,
        calls: 0,
        failures: 0,
        debug: false,
        captures: 0,
        round_captures: 0,
        last_capture: None,
        last_preview: None,
        observation: None,
        round: 0,
        changed_round: None,
        log: vec![],
    }
}

#[tokio::test]
async fn input_guards_reject_before_any_desktop_helpers_run() {
    let (tx, _rx) = mpsc::channel(64);
    let mut view = isolated(Access::View);
    assert!(
        view.execute("type_text", json!({"text":"not sent"}), &tx)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("view-only")
    );
    let mut control = isolated(Access::Control);
    assert!(
        control
            .execute("mouse_click", json!({"x":0,"y":0}), &tx)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("inspect_window")
    );
    control.actions = control.limits.max_actions;
    assert!(
        control
            .execute("press_key", json!({"key":"Enter"}), &tx)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("limit")
    );
    assert_eq!(control.log.len(), 2);
    assert_eq!(control.log[0]["ok"], false);
}

#[tokio::test]
async fn confirmation_is_explicit_and_cancel_safe() {
    let mut computer = isolated(Access::Control);
    assert!(computer.confirm("test".into()).await.is_err());
    let (tx, mut rx) = mpsc::channel::<Approval>(1);
    computer.approvals = Some(tx);
    let response = tokio::spawn(async move {
        let request = rx.recv().await.unwrap();
        assert_eq!(request.prompt, "Exact harmless action");
        request.answer.send(false).unwrap();
    });
    assert!(
        computer
            .confirm("Exact harmless action".into())
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("declined")
    );
    response.await.unwrap();
    let (tx, mut rx) = mpsc::channel::<Approval>(1);
    computer.approvals = Some(tx);
    let request = computer.confirm("cancel".into());
    tokio::pin!(request);
    tokio::select! { result=&mut request=>panic!("approval unexpectedly resolved: {result:?}"), approval=rx.recv()=>{drop(approval.unwrap());} }
    assert!(request.await.is_err());
}

#[tokio::test]
async fn cancelling_a_desktop_helper_kills_its_process_group() {
    let root = std::env::temp_dir().join(format!("reca-bs-helper-cancel-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let marker = root.join("should-not-exist");
    let command = format!(
        "sleep 1; touch '{}'",
        marker.to_string_lossy().replace('\'', "'\\''")
    );
    assert!(
        tokio::time::timeout(
            Duration::from_millis(50),
            run("sh", &["-c".into(), command])
        )
        .await
        .is_err()
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(
        !marker.exists(),
        "a cancelled desktop helper's descendant survived"
    );
    fs::remove_dir(root).unwrap();
}

#[test]
fn bounds_and_unsupported_keys_are_checked_before_actions() {
    let window = parse_hyprland_windows(
        br#"[{"address":"0x123","at":[-100,20],"size":[80,40],"mapped":true}]"#,
    )
    .unwrap()
    .remove(0);
    assert!(
        validate_input(
            "mouse_click",
            &json!({"x":0,"y":30,"button":"left"}),
            &window
        )
        .is_err()
    );
    assert!(
        validate_input(
            "mouse_click",
            &json!({"x":-60,"y":30,"button":"bad"}),
            &window
        )
        .is_err()
    );
    assert!(validate_input("key_combo", &json!({"keys":["A","B"]}), &window).is_err());
    assert!(validate_input("type_text", &json!({"text":"secret\u{1b}action"}), &window).is_err());
    assert!(validate_input("key_combo", &json!({"keys":["Ctrl","A"]}), &window).is_ok());
    assert!(
        validate_input(
            "mouse_click",
            &json!({"x":-60,"y":30,"button":"left"}),
            &window
        )
        .is_ok()
    );
}

#[test]
fn binary_images_do_not_trigger_text_context_compaction() {
    let messages = vec![
        ToolResult {
            value: json!({"finding":"settings page"}),
            image: Some(format!("data:image/jpeg;base64,{}", "A".repeat(500_000))),
        }
        .image_message("c")
        .unwrap(),
    ];
    assert!(super::super::context::approximate_tokens(&messages) < 200);
    assert!(
        serde_json::to_string(&text_context(&messages))
            .unwrap()
            .contains("settings page")
    );
}

#[tokio::test]
#[ignore = "requires live Hyprland, grim, Kitty, and the pre-built harmless example; creates only its own fixture window"]
async fn live_hyprland_capture_input_and_visual_verification() {
    let root = PathBuf::from(
        std::env::var_os("RECA_BS_DESKTOP_TEST_ROOT")
            .unwrap_or_else(|| std::env::temp_dir().into_os_string()),
    )
    .join(format!("reca-bs-desktop-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let fixture = std::env::var_os("RECA_BS_FIXTURE_BIN")
        .expect("build --example computer_fixture, set RECA_BS_FIXTURE_BIN");
    let previous = active_id().await.ok();
    let mut command = Command::new("kitty");
    command
        .args([
            "--class",
            "reca-bs-computer-fixture",
            "--title",
            "RECA-BS harmless fixture",
            "--override",
            "confirm_os_window_close=0",
        ])
        .arg(fixture)
        .arg(&root);
    let mut child = process::ManagedChild::spawn(&mut command).unwrap();
    let (approval_tx, mut approval_rx) = mpsc::channel::<Approval>(1);
    let approve = tokio::spawn(async move {
        while let Some(approval) = approval_rx.recv().await {
            assert!(approval.prompt.contains("reca-bs-computer-fixture"));
            let _ = approval.answer.send(true);
        }
    });
    let mut config = config(root.clone());
    config.computer_approvals = Some(approval_tx);
    let mut computer = Computer::new(&config).unwrap();
    let (tx, mut rx) = mpsc::channel(128);
    let events = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let result: Result<()> = async {
        let found = computer
            .execute(
                "wait_for_window",
                json!({"condition":{"class":"reca-bs-computer-fixture"},"timeout":15}),
                &tx,
            )
            .await?;
        let id = found.value["window"]["id"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(500)).await;
        computer.next_round();
        computer
            .execute("focus_window", json!({"id":id}), &tx)
            .await?;
        computer.next_round();
        let before = computer
            .execute("inspect_window", json!({"window":id}), &tx)
            .await?;
        save_vision(&root.join("before.jpg"), &before)?;
        // Attempting mutation in the same batch must be denied before approval.
        assert!(
            computer
                .execute("type_text", json!({"text":"wrong"}), &tx)
                .await
                .is_err()
        );
        computer.next_round();
        let after = computer
            .execute("type_text", json!({"text":"RECA vision verified"}), &tx)
            .await?;
        save_vision(&root.join("after.jpg"), &after)?;
        assert_eq!(read_state(&root)["text"], "RECA vision verified");
        computer.next_round();
        let window = computer.window(&id).await?;
        computer
            .execute(
                "mouse_click",
                json!({"button":"left","x":window.x+100,"y":window.y+70}),
                &tx,
            )
            .await?;
        assert!(read_state(&root)["clicks"].as_u64().unwrap() > 0);
        computer.next_round();
        computer.execute("mouse_move",json!({"x":window.x+120,"y":window.y+90}),&tx).await?;
        computer.next_round();
        computer.execute("mouse_scroll",json!({"direction":"down","amount":3}),&tx).await?;
        ensure!(read_state(&root)["scrolls"].as_u64().unwrap()>0,"no real scroll event received");
        computer.next_round();
        computer
            .execute("press_key", json!({"key":"End"}), &tx)
            .await?;
        computer.next_round();
        computer
            .execute("key_combo", json!({"keys":["Shift","A"]}), &tx)
            .await?;
        assert!(read_state(&root)["text"].as_str().unwrap().ends_with('A'));
        computer.next_round();
        computer.execute("type_text",json!({"text":" árvíz 界"}),&tx).await?;
        ensure!(read_state(&root)["text"].as_str().unwrap().ends_with(" árvíz 界"),"Unicode typing did not reach the fixture");
        computer.next_round();
        let region = Rect::window(&computer.window(&id).await?);
        computer
            .execute(
                "inspect_region",
                json!({"x":region.x,"y":region.y,"width":region.width,"height":region.height}),
                &tx,
            )
            .await?;
        let (_,outputs)=computer.inventory().await?;
        if let Some(output)=outputs.iter().find(|m|m.id!=computer.observation.as_ref().unwrap().window.monitor_id && m.workspace>0) {
            // Test setup touches only this fixture, never another application.
            dispatch("movetoworkspacesilent",&format!("{},address:{id}",output.workspace)).await?;
            tokio::time::sleep(Duration::from_millis(500)).await;
            computer.next_round();
            ensure!(computer.execute("type_text",json!({"text":"not sent to stale geometry"}),&tx).await.is_err(),"stale multi-monitor observation was accepted");
            let captured=computer.execute("inspect_window",json!({"window":id}),&tx).await?;
            ensure!(captured.value["layout"]["x"].as_i64().unwrap()>=i64::from(output.rect.x),"wrong second-monitor origin");
            computer.next_round();
            computer.execute("type_text",json!({"text":" B"}),&tx).await?;
            ensure!(read_state(&root)["text"].as_str().unwrap().ends_with(" B"),"input at second-monitor offset failed");
            println!("Verified real second-monitor coordinates on {}",output.name);
        }
        // Optional paid-model check: the challenge exists only in the pixels,
        // never in the task or tool metadata. Reject shell/file shortcuts.
        if std::env::var_os("RECA_BS_LIVE_CODEX_VISION").is_some() {
            computer.next_round();
            computer.execute("key_combo",json!({"keys":["Ctrl","U"]}),&tx).await?;
            let mut cfg=config.clone(); cfg.backend=super::super::cli::Backend::Codex; cfg.model=None;
            let store=super::super::session::Store::at(root.join("sessions"),"live-desktop-test")?;
            let mut session=super::super::session::Session::new(&cfg);
            let (model_tx,mut model_rx)=mpsc::channel(128);
            let (cancel_tx,cancel)=tokio::sync::watch::channel(false);
            let monitor=tokio::spawn(async move {
                let mut screenshots=0;
                while let Some(event)=model_rx.recv().await {match event {
                    Event::Command(_)=>{let _=cancel_tx.send(true);bail!("model used shell instead of actual vision");},
                    Event::Image(_)=>screenshots+=1,
                    Event::Diagnostic(message)=>eprintln!("Model diagnostic: {message}"),
                    _=>{},
                }}
                Ok::<_,anyhow::Error>(screenshots)
            });
            let task="Test ONLY the harmless window with class reca-bs-computer-fixture. Use only the provided list_windows, inspect_window and type_text tools, never shell/files/MCP. Inspect its actual image, read the random text after 'Visual challenge:', and type that exact challenge into its 'Type here' field (no Enter). Examine the post-action image and report whether the two strings match. Do not touch other windows. The user authorizes precisely this harmless test.";
            let result=tokio::time::timeout(Duration::from_secs(120),super::super::codex::run(&cfg,task,None,&model_tx,cancel,&mut session,&store)).await??;
            drop(model_tx); assert!(monitor.await??>=2,"model did not inspect before and after");
            let state=read_state(&root);ensure!(state["text"]==state["challenge"],"model did not reproduce the visual challenge");
            println!("Live model vision verified: {}",result.final_answer);
        }
        println!("Real before/after images: {}", root.display());
        Ok(())
    }
    .await;
    child.stop().await;
    if let Some(id) = previous {
        let _ = dispatch("focuswindow", &format!("address:{id}")).await;
    }
    drop(computer);
    approve.abort();
    drop(tx);
    let _ = events.await;
    result.unwrap();
}
fn read_state(root: &std::path::Path) -> Value {
    serde_json::from_slice(&fs::read(root.join("state.json")).unwrap()).unwrap()
}
fn save_vision(path: &std::path::Path, result: &ToolResult) -> Result<()> {
    let url = result.image.as_deref().context("real image missing")?;
    fs::write(
        path,
        STANDARD.decode(
            url.strip_prefix("data:image/jpeg;base64,")
                .context("incorrect image protocol")?,
        )?,
    )?;
    Ok(())
}

#[test]
fn definitions_obey_access() {
    assert!(definitions(Access::Off).is_empty());
    assert_eq!(definitions(Access::View).len(), 6);
    assert_eq!(definitions(Access::Control).len(), 13);
    assert!(
        !definitions(Access::View)
            .iter()
            .any(|t| t["function"]["name"] == "type_text")
    );
}

#[test]
fn geometry_uses_logical_offsets_scale_and_rotation() {
    let outputs = monitors(json!([
        {"id":0,"name":"left","width":2560,"height":1440,"scale":2.0,"x":-1280,"y":0},
        {"id":1,"name":"portrait","width":1920,"height":1080,"scale":1.0,"transform":1,"x":0,"y":0}
    ]))
    .unwrap();
    assert_eq!(
        outputs[0].rect,
        Rect {
            x: -1280,
            y: 0,
            width: 1280,
            height: 720
        }
    );
    assert_eq!(outputs[1].rect.width, 1080);
    assert_eq!(outputs[1].rect.height, 1920);
    assert!(outputs[0].rect.contains(-1, 719));
    assert!(!outputs[0].rect.contains(0, 0));
}

#[test]
fn images_are_delivered_in_both_protocols_not_paths() {
    let result = ToolResult {
        value: json!({"captured":true}),
        image: Some("data:image/jpeg;base64,actual".into()),
    };
    assert_eq!(result.codex_items()[1]["type"], "inputImage");
    let message = result.image_message("call-1").unwrap();
    assert_eq!(
        message["content"][1]["image_url"]["url"],
        "data:image/jpeg;base64,actual"
    );
    let mut history = vec![message.clone(), message.clone(), message];
    trim_images(&mut history);
    assert_eq!(history[0]["content"].as_array().unwrap().len(), 1);
    assert_eq!(history[2]["content"].as_array().unwrap().len(), 2);
    assert!(
        !serde_json::to_string(&text_context(&history))
            .unwrap()
            .contains("base64")
    );
}
