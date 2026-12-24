//! RECA: hold a key, speak, and Claude Code does it.

mod agent;
mod approval;
mod audio;
mod clipboard;
mod computer;
mod config;
mod context;
mod cursor;
mod daemon;
mod desktop;
mod discord;
mod friends;
mod hotkey;
mod input;
mod intuition;
mod ipc;
mod mcp;
mod media;
mod panels;
mod popup;
mod quick;
mod screenshot;
mod sound;
mod transcribe;
mod usage;
mod web;
mod windows;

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
    /// List the triggers the agent has set (Intuition).
    Triggers,
    /// Delete one of the agent's triggers by id or name.
    DeleteTrigger { id: String },
    /// Install the fish hook that lets command triggers see finished shell commands.
    InstallShellHook,
    /// Print the shell hook for fish or bash (to source it yourself).
    ShellHook {
        #[arg(default_value = "fish")]
        shell: String,
    },
    /// Report a finished shell command to Intuition (used by the shell hook).
    #[command(hide = true)]
    Hook {
        #[command(subcommand)]
        event: HookEvent,
    },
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
    /// Save your Discord bot's token, so you can DM RECA.
    DiscordToken,
    /// Save the Claude token friends' Discord chats run on (from `claude setup-token`).
    FriendsToken,
    /// The MCP server Claude Code starts for RECA's tools (internal).
    #[command(hide = true)]
    Mcp {
        /// Only the tools of this friend's Discord chat.
        #[arg(long)]
        friend: Option<u64>,
    },
    /// Claude Code's hook that keeps friends' browsing off the home network (internal).
    #[command(hide = true)]
    GuardFetch,
    /// Claude Code's hook that asks before risky shell commands (internal).
    #[command(hide = true)]
    Approve,
}

#[derive(Subcommand)]
enum HookEvent {
    Command {
        #[arg(long, default_value_t = 0)]
        status: i32,
        #[arg(long, default_value_t = 0)]
        duration_ms: u64,
        #[arg(long, default_value = "")]
        cwd: String,
        #[arg(last = true)]
        line: Vec<String>,
    },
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
        Command::Triggers => list_triggers().await,
        Command::DeleteTrigger { id } => {
            ipc::intuition(&serde_json::json!({"op": "delete", "id": id}))
                .await
                .map(|_| println!("deleted {id}"))
        }
        Command::InstallShellHook => intuition::install_shell_hook().map(|path| {
            println!(
                "wrote {}; open a new terminal to start reporting commands",
                path.display()
            )
        }),
        Command::ShellHook { shell } => intuition::shell_hook(&shell).map(|hook| print!("{hook}")),
        Command::Hook {
            event:
                HookEvent::Command {
                    status,
                    duration_ms,
                    cwd,
                    line,
                },
        } => ipc::intuition(&serde_json::json!({
            "op": "command",
            "line": line.join(" "),
            "status": status,
            "duration_ms": duration_ms,
            "cwd": cwd,
        }))
        .await
        .map(|_| ()),
        Command::Screenshot { target, output } => take_screenshot(&target, &output).await,
        Command::Transcribe { file } => transcribe_file(&file).await,
        Command::DiscordToken => save_discord_token().await,
        Command::FriendsToken => save_friends_token(),
        Command::Mcp { friend } => mcp::serve(friend).await,
        Command::GuardFetch => friends::guard_fetch().await,
        Command::Approve => approval::hook().await,
    };
    if let Err(error) = result {
        eprintln!("reca: {error:#}");
        std::process::exit(1);
    }
}

async fn list_triggers() -> Result<()> {
    let result = ipc::intuition(&serde_json::json!({"op": "list"})).await?;
    let triggers = result["triggers"].as_array().cloned().unwrap_or_default();
    if triggers.is_empty() {
        println!("No triggers. Ask RECA to remind you of something or to react to an event.");
    }
    for (trigger, details) in triggers
        .iter()
        .zip(result["details"].as_array().into_iter().flatten())
    {
        println!("• {}", trigger.as_str().unwrap_or_default());
        println!("    → {}", details["prompt"].as_str().unwrap_or_default());
    }
    Ok(())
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
    let text = transcriber.transcribe(samples).await;
    let elapsed = started.elapsed().as_secs_f32();
    transcriber.stop().await;
    println!("{}", text?);
    eprintln!("({elapsed:.2}s including model load)");
    Ok(())
}

async fn save_discord_token() -> Result<()> {
    let token = read_hidden("Bot token (Discord Developer Portal > Bot > Reset Token): ")?;
    let name = discord::check_token(&token).await?;
    let path = config::write_secret(config::DISCORD_TOKEN, &token)?;
    println!(
        "Saved to {}. RECA will be online as {name}.",
        path.display()
    );
    let settings = config::Config::load()?.discord;
    if settings.owner().is_none() {
        println!(
            "Next: put your Discord user ID in {} as owner under [discord].",
            config::config_path()?.display()
        );
    }
    Ok(())
}

fn save_friends_token() -> Result<()> {
    let token = read_hidden("Token from `claude setup-token` (starts with sk-ant-oat): ")?;
    if !token.starts_with("sk-ant-oat") || token.contains(char::is_whitespace) {
        anyhow::bail!("that isn't a token from `claude setup-token`");
    }
    let path = config::write_secret(config::FRIENDS_TOKEN, &token)?;
    println!("Saved to {}. Friends can chat now.", path.display());
    Ok(())
}

/// Reads a secret from the terminal without showing it (or from a pipe).
fn read_hidden(prompt: &str) -> Result<String> {
    let mut shown: libc::termios = unsafe { std::mem::zeroed() };
    let terminal = unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut shown) } == 0;
    if terminal {
        eprint!("{prompt}");
        let mut hidden = shown;
        hidden.c_lflag &= !libc::ECHO;
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &hidden) };
    }
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    if terminal {
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &shown) };
        eprintln!();
    }
    read.context("reading the token")?;
    let secret = line.trim();
    if secret.is_empty() {
        anyhow::bail!("no token given");
    }
    Ok(secret.to_owned())
}

/// Programs RECA opens for the user belong to its service, too. They stay
/// open when RECA stops or restarts (`KillMode`), and one that runs out of
/// memory doesn't take RECA along (`OOMPolicy`).
fn service_unit(exe: &std::path::Path, path: &str) -> String {
    format!(
        "[Unit]\n\
         Description=RECA voice assistant\n\
         PartOf=graphical-session.target\n\
         After=graphical-session.target\n\
         \n\
         [Service]\n\
         ExecStart={exe}\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         KillMode=process\n\
         OOMPolicy=continue\n\
         Environment=PATH={path}\n\
         \n\
         [Install]\n\
         WantedBy=graphical-session.target\n",
        exe = exe.display(),
    )
}

fn install_service() -> Result<()> {
    let path = std::env::var("PATH").unwrap_or_default();
    let unit = service_unit(&config::executable()?, &path);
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
