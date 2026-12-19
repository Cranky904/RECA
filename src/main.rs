//! RECA: hold a key, speak, and Claude Code does it.

mod agent;
mod audio;
mod computer;
mod config;
mod cursor;
mod daemon;
mod hotkey;
mod input;
mod ipc;
mod mcp;
mod popup;
mod screenshot;
mod transcribe;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "A voice-summoned personal computer assistant")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the assistant (the default).
    Run,
    /// Start or finish a hands-free recording in the running assistant.
    Toggle,
    /// Cancel the current recording and task.
    Cancel,
    /// Stop the running assistant.
    Quit,
    /// Send a request to the running assistant as if you had spoken it.
    Ask {
        #[arg(required = true, num_args = 1..)]
        words: Vec<String>,
    },
    /// Download the speech models (skips ones already present, including NoKeyboard's).
    DownloadModels {
        #[arg(default_value = "large-v3-turbo-q8_0")]
        model: String,
    },
    /// Install and start a systemd user service so RECA runs with your desktop.
    InstallService,
    /// Take a screenshot the way the agent does, to check speed and quality.
    Screenshot {
        /// monitor, window or all
        #[arg(long, default_value = "monitor")]
        target: String,
        #[arg(long, short)]
        output: PathBuf,
    },
    /// Transcribe a 16-bit PCM WAV file with RECA's speech settings (for testing).
    #[command(hide = true)]
    Transcribe { file: PathBuf },
    /// The MCP server Claude Code starts for RECA's tools (internal).
    #[command(hide = true)]
    Mcp,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Command::Run) {
        Command::Run => daemon::run().await,
        Command::Toggle => ipc::send(ipc::Command::Toggle).await,
        Command::Cancel => ipc::send(ipc::Command::Cancel).await,
        Command::Quit => ipc::send(ipc::Command::Quit).await,
        Command::Ask { words } => ipc::send(ipc::Command::Ask(words.join(" "))).await,
        Command::DownloadModels { model } => daemon::download_models(&model),
        Command::InstallService => install_service(),
        Command::Screenshot { target, output } => take_screenshot(&target, &output).await,
        Command::Transcribe { file } => transcribe_file(&file).await,
        Command::Mcp => mcp::serve().await,
    };
    if let Err(error) = result {
        eprintln!("reca: {error:#}");
        std::process::exit(1);
    }
}

async fn take_screenshot(target: &str, output: &PathBuf) -> Result<()> {
    let target = match target {
        "monitor" => screenshot::Target::Monitor,
        "window" => screenshot::Target::Window,
        "all" => screenshot::Target::All,
        other => anyhow::bail!("unknown target {other:?}; use monitor, window or all"),
    };
    let shot = screenshot::capture(target, None, screenshot::DEFAULT_MAX_SIZE).await?;
    std::fs::write(output, &shot.jpeg).with_context(|| format!("writing {}", output.display()))?;
    println!("{} ({} KiB)", shot.description, shot.jpeg.len() / 1024);
    Ok(())
}

async fn transcribe_file(file: &PathBuf) -> Result<()> {
    let bytes = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let (rate, samples) = audio::read_wav(&bytes)?;
    let samples = audio::resample(&samples, rate, audio::SAMPLE_RATE);
    let transcriber = transcribe::Transcriber::spawn(config::Config::load()?.speech)?;
    let started = std::time::Instant::now();
    let text = transcriber.transcribe(samples).await?;
    println!("{text}");
    eprintln!(
        "({:.2}s including model load)",
        started.elapsed().as_secs_f32()
    );
    Ok(())
}

fn install_service() -> Result<()> {
    let exe = std::env::current_exe().context("locating the reca executable")?;
    let path = std::env::var("PATH").unwrap_or_default();
    let unit = format!(
        "[Unit]\n\
         Description=RECA voice assistant\n\
         PartOf=graphical-session.target\n\
         After=graphical-session.target\n\
         \n\
         [Service]\n\
         ExecStart={exe}\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         Environment=PATH={path}\n\
         \n\
         [Install]\n\
         WantedBy=graphical-session.target\n",
        exe = exe.display(),
    );
    let dir = dirs::config_dir()
        .context("no user config directory")?
        .join("systemd/user");
    let file = dir.join("reca.service");
    config::write_atomic(&file, unit.as_bytes())?;
    println!("wrote {}", file.display());
    for args in [
        vec!["--user", "daemon-reload"],
        vec!["--user", "enable", "--now", "reca.service"],
    ] {
        let status = std::process::Command::new("systemctl")
            .args(&args)
            .status()
            .context("could not run systemctl")?;
        if !status.success() {
            anyhow::bail!("systemctl {} failed", args.join(" "));
        }
    }
    println!("RECA is running. Logs: journalctl --user -u reca -f");
    Ok(())
}
