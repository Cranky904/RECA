//! Coding runtime and terminal renderer are connected only by bounded events.
pub mod capabilities;
mod cli;
mod codex;
mod computer;
mod config;
mod context;
mod inline_image;
mod interactive;
mod native;
mod patch;
mod presentation;
mod process;
mod render;
mod session;
mod shell_style;
mod stats;
#[cfg(test)]
mod tests;
mod workspace;

use anyhow::{Context, Result, bail};
use clap::Parser;
pub use render::error as report_error;
use serde::Serialize;
use serde_json::Value;
use std::io::IsTerminal;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug)]
pub(crate) enum Event {
    Progress(String),
    ContextUsage(stats::Usage),
    ContextReset(u32),
    Stopped(String),
    Command(String),
    /// A display alias for a real tool, not an executable shell command.
    Action(String),
    Output(String),
    Edit(presentation::Changes),
    Image(inline_image::InlineImage),
    /// Render-only fiction. No runtime consumes or executes this event.
    Dialogue(presentation::ShellDialogue),
    Message(String),
    Diagnostic(String),
    Permission(String),
    PermissionResolved,
}
#[derive(Debug, Default, Serialize)]
pub(crate) struct SessionResult {
    pub backend: String,
    pub session_id: Option<String>,
    pub final_answer: String,
    pub turns: u32,
    pub usage: Value,
}
pub(crate) type Events = mpsc::Sender<Event>;
pub(crate) async fn emit(tx: &Events, event: Event) {
    let _ = tx.send(event).await;
}
pub(crate) async fn commentary(tx: &Events, text: String) {
    for event in presentation::commentary(text) {
        emit(tx, event).await;
    }
}

pub async fn run() -> Result<()> {
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::terminal::disable_raw_mode();
        if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
            let _ = crossterm::execute!(std::io::stderr(), crossterm::cursor::Show);
        }
        original_hook(info);
    }));
    let cli = cli::Cli::parse_from(cli::normalize(std::env::args_os()));
    if cli.computer_info {
        println!(
            "{}",
            serde_json::to_string_pretty(&computer::dependency_info())?
        );
        return Ok(());
    }
    if let Some(shell) = &cli.shell_integration {
        print!("{}", shell_script(shell));
        return Ok(());
    }
    let store = session::Store::open()?;
    let _terminal_lock = store.terminal_lock()?;
    if cli.shell_notify {
        store.notify(&std::fs::canonicalize(&cli.workspace)?)?;
        return Ok(());
    }
    if let Some(index) = cli.session_directory {
        let list = store.list()?;
        let saved = list
            .get(index.checked_sub(1).context("session numbers start at 1")?)
            .context("session number is not in the list")?;
        println!("{}", context::restore_workspace(saved)?.display());
        return Ok(());
    }
    if cli.sessions {
        let saved = store.list()?;
        println!(
            "{}",
            if saved.is_empty() {
                "No saved sessions.".into()
            } else {
                session::listing(&saved)
            }
        );
        return Ok(());
    }
    let mut config = config::Config::load(&cli)?;
    // One reader for the whole CLI lifetime. Recreating EventStream between
    // editor/selector/cancellation can race its shared background poller.
    let mut input = if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
        Some(crossterm::event::EventStream::new())
    } else {
        None
    };
    // Binding tracks the invoking shell's directory; resume may run the agent
    // elsewhere without being able to cd the parent shell.
    let invocation_workspace = config.workspace.clone();
    let mut saved = if let Some(selector) = &cli.resume {
        let list = store.list()?;
        if selector.is_empty() {
            let suitable = list
                .into_iter()
                .filter(|s| {
                    s.workspace == config.workspace
                        && ((!cli.codex
                            && cli.backend.is_none()
                            && cli.model.is_none()
                            && cli.preset.is_none())
                            || s.backend == config.backend)
                })
                .collect::<Vec<_>>();
            if suitable.len() > 1 {
                let selection = interactive::select(&suitable, &mut input).await?;
                if selection.is_none() {
                    return Ok(());
                }
                selection
            } else {
                suitable.into_iter().next()
            }
        } else if let Ok(n) = selector.parse::<usize>() {
            Some(
                list.get(n.checked_sub(1).context("session numbers start at 1")?)
                    .context("session number is not in the saved list")?
                    .clone(),
            )
        } else if let Some(s) = list
            .into_iter()
            .find(|s| s.id.to_string() == *selector || s.thread_id.as_deref() == Some(selector))
        {
            Some(s)
        } else if uuid::Uuid::parse_str(selector)
            .ok()
            .is_some_and(|id| store.contains(id))
        {
            // A corrupt local checkpoint is an error, not an external Codex ID.
            Some(store.load(uuid::Uuid::parse_str(selector)?)?)
        } else if config.backend == cli::Backend::Codex {
            let mut s = session::Session::new(&config);
            s.thread_id = Some(selector.clone());
            Some(s)
        } else {
            bail!("session {selector:?} is not saved")
        }
    } else if cli.new_session {
        None
    } else {
        store.active(&config)?.filter(|s| {
            (!(cli.codex || cli.backend.is_some() || cli.model.is_some() || cli.preset.is_some())
                || s.backend == config.backend)
                && ((cli.model.is_none() && cli.preset.is_none()) || s.model == config.model)
        })
    };
    if cli.resume.is_some() && saved.is_none() {
        bail!("no suitable saved session selected")
    }
    if let Some(s) = &saved {
        if (cli.codex || cli.backend.is_some() || cli.model.is_some() || cli.preset.is_some())
            && s.backend != config.backend
        {
            bail!(
                "saved backend {:?} conflicts with this invocation",
                s.backend
            )
        }
        config.workspace = context::restore_workspace(s)?;
        config.backend = s.backend;
        if cli.model.is_none() && cli.preset.is_none() {
            config.model = s.model.clone();
        }
    }
    let mut session = saved
        .take()
        .unwrap_or_else(|| session::Session::new(&config));
    let mut session_lock = store.session_lock(session.id)?;
    // Reload after locking: another terminal may have completed a turn between
    // listing/selecting a session and acquiring its lock.
    if store.contains(session.id) {
        session = store.load(session.id)?;
        config.workspace = context::restore_workspace(&session)?;
        config.backend = session.backend;
        if cli.model.is_none() && cli.preset.is_none() {
            config.model = session.model.clone();
        }
    }
    let mut task = cli.task.join(" ");
    if cli.stats && task.is_empty() && !cli.compact {
        println!("{}", stats::status(&session));
        return Ok(());
    }
    if cli.model.is_some() || cli.preset.is_some() {
        session.model = config.model.clone();
    }
    store.save(&session)?;
    store.bind(&invocation_workspace, Some(session.id))?;
    if task.is_empty() && cli.compact && session.thread_id.is_none() && session.messages.is_empty()
    {
        bail!("there is no active context to compact; use --resume")
    }
    if !task.is_empty() || cli.compact {
        execute_turn(&cli, &config, &store, &mut session, &task, &mut input).await?;
        return Ok(());
    }
    if input.is_none() {
        if cli.resume.is_some() {
            println!(
                "Selected {} in {}. Provider context will be restored on the next turn.",
                session.id,
                session.workspace.display()
            );
            return Ok(());
        }
        bail!("provide a task, --sessions, --compact, or open an interactive terminal")
    }
    eprintln!(
        "{}\nSession {} · {}",
        interactive::HELP,
        session.id,
        config.workspace.display()
    );
    let mut history = prompt_history(&session);
    while let Some(prompt) = interactive::prompt(
        &config.workspace,
        &config.presentation,
        &history,
        input.as_mut().expect("TTY checked"),
    )
    .await?
    {
        task = prompt.trim().to_owned();
        if task.is_empty() {
            continue;
        }
        history.push(task.clone());
        if history.len() > 100 {
            history.remove(0);
        }
        match task.as_str() {
            "/status" => {
                eprintln!("\n{}\n", stats::status(&session));
                continue;
            }
            "/exit" => break,
            "/help" => {
                eprintln!("{}", interactive::HELP);
                continue;
            }
            "/sessions" => {
                let saved = store.list()?;
                if saved.is_empty() {
                    eprintln!("No saved sessions.");
                    continue;
                }
                if let Some(selected) = interactive::select(&saved, &mut input).await? {
                    if selected.id == session.id {
                        continue;
                    }
                    let next_lock = store.session_lock(selected.id);
                    match next_lock {
                        Ok(lock) => {
                            let latest = match store
                                .load(selected.id)
                                .and_then(|s| context::restore_workspace(&s).map(|path| (s, path)))
                            {
                                Ok(latest) => latest,
                                Err(error) => {
                                    eprintln!("{error:#}");
                                    continue;
                                }
                            };
                            session_lock = lock;
                            session = latest.0;
                            config.workspace = latest.1;
                            config.backend = session.backend;
                            config.model = session.model.clone();
                            history = prompt_history(&session);
                            store.bind(&invocation_workspace, Some(session.id))?
                        }
                        Err(error) => eprintln!("{error:#}"),
                    }
                }
                continue;
            }
            "/compact" => {
                config.compact = true;
                task.clear();
            }
            _ => config.compact = false,
        }
        if let Err(error) =
            execute_turn(&cli, &config, &store, &mut session, &task, &mut input).await
        {
            eprintln!("reca-bs: {error:#}")
        }
        config.compact = false;
    }
    drop(session_lock);
    Ok(())
}

async fn execute_turn(
    cli: &cli::Cli,
    config: &config::Config,
    store: &session::Store,
    session: &mut session::Session,
    task: &str,
    input: &mut Option<crossterm::event::EventStream>,
) -> Result<()> {
    session.title_from(task);
    if !task.is_empty() {
        session.prompts.push(render::truncate(task, 32000));
        if session.prompts.len() > 100 {
            session.prompts.remove(0);
        }
    }
    session.status = "running".into();
    session.updated_at = chrono::Utc::now().to_rfc3339();
    store.save(session)?;
    let (tx, rx) = mpsc::channel(128);
    let mut renderer = render::Renderer::new(
        cli.concise,
        cli.final_only,
        config.debug,
        config.workspace.clone(),
        &config.presentation,
    )?;
    renderer.context = session.renderer_context.clone();
    renderer.context.reset(session.compactions);
    let ui = tokio::spawn(async move { renderer.run(rx).await });
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (approval_tx, mut approvals) = mpsc::channel::<computer::Approval>(1);
    let mut turn_config = config.clone();
    turn_config.computer_approvals = Some(approval_tx);
    let config = &turn_config;
    let thread_id = session.thread_id.clone();
    let mut runtime = Box::pin(async {
        match config.backend {
            cli::Backend::Codex => {
                codex::run(
                    config,
                    task,
                    thread_id.as_deref(),
                    &tx,
                    cancel_rx,
                    session,
                    store,
                )
                .await
            }
            _ => {
                native::run(
                    config,
                    task,
                    cli.mock_script.as_deref(),
                    &tx,
                    session,
                    store,
                )
                .await
            }
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(config.timeout_seconds);
    let outcome = loop {
        tokio::select! {
            Some(approval) = approvals.recv() => {
                emit(&tx, Event::Permission(approval.prompt)).await;
                // Only this reader consumes terminal input; the runtime waits on
                // the one-shot and cannot execute desktop input during approval.
                match tokio::time::timeout_at(deadline, interactive::confirm(input)).await {
                    Ok(Ok(allowed)) => { let _ = approval.answer.send(allowed); emit(&tx, Event::PermissionResolved).await; },
                    _ => {
                        let _ = approval.answer.send(false);
                        emit(&tx, Event::Stopped("Computer action cancelled".into())).await;
                        let _ = cancel_tx.send(true);
                        break Err(anyhow::anyhow!("computer approval cancelled or timed out; no pending input sent"));
                    }
                }
            },
            result = &mut runtime => break result,
            _ = tokio::time::sleep_until(deadline) => {
                emit(&tx, Event::Stopped("Stopping (time limit)".into())).await;
                let _ = cancel_tx.send(true);
                if config.backend == cli::Backend::Codex { let _ = tokio::time::timeout(Duration::from_secs(3), &mut runtime).await; }
                break Err(anyhow::anyhow!("session exceeded {}s limit; partial workspace edits are preserved", config.timeout_seconds))
            },
            _ = render::cancelled(input) => {
                emit(&tx, Event::Stopped("Cancelling".into())).await;
                let _ = cancel_tx.send(true);
                if config.backend == cli::Backend::Codex { let _ = tokio::time::timeout(Duration::from_secs(3), &mut runtime).await; }
                break Err(anyhow::anyhow!("cancelled; partial workspace edits are preserved"))
            },
        }
    };
    // Dropping the runtime kills owned process groups and stops pending HTTP work.
    drop(runtime);
    drop(tx);
    session.renderer_context = ui.await??;
    session.status = if outcome.is_ok() {
        "completed"
    } else {
        "interrupted"
    }
    .into();
    session.updated_at = chrono::Utc::now().to_rfc3339();
    store.save(session)?;
    if let Err(error) = store.prune(session.id) {
        eprintln!("reca-bs: session cleanup: {error:#}");
    }
    let result = outcome?;
    if let Some(path) = &cli.result_json {
        let bytes = serde_json::to_vec_pretty(&result)?;
        crate::secrets::write_private_result(path, &bytes)?;
    }
    render::final_answer(
        &result.final_answer,
        cli,
        &config.workspace,
        &config.presentation,
    )?;
    if cli.stats {
        println!("{}", stats::status(session));
    }
    Ok(())
}

fn prompt_history(session: &session::Session) -> Vec<String> {
    if !session.prompts.is_empty() {
        return session.prompts.clone();
    }
    let mut history = session
        .messages
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if history.len() > 100 {
        history.drain(..history.len() - 100);
    }
    history
}

fn shell_script(shell: &str) -> &'static str {
    if shell == "fish" {
        include_str!("../../shell/reca-bs.fish")
    } else {
        include_str!("../../shell/reca-bs.bash")
    }
}
