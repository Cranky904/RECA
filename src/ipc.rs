//! A Unix socket for `reca toggle`, `reca cancel`, `reca ask` and `reca quit`
//! (which also keeps a second daemon from starting), and for the JSON
//! requests the agent's tools send to the daemon's services.

use crate::{
    computer::Computer,
    config,
    desktop::Desktop,
    discord::Discord,
    intuition::{self, Intuition},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Interest},
    net::{UnixListener, UnixStream, unix::OwnedWriteHalf},
    sync::mpsc,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Toggle,
    Cancel,
    Quit,
    /// Send text to the agent as if it had been spoken.
    Ask(String),
}

impl Command {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        match text {
            "toggle" => Some(Self::Toggle),
            "cancel" => Some(Self::Cancel),
            "quit" => Some(Self::Quit),
            _ => {
                let request = match text.strip_prefix("ask-json ") {
                    Some(quoted) => serde_json::from_str(quoted).ok()?,
                    None => text.strip_prefix("ask ")?.to_owned(),
                };
                let request = request.trim();
                (!request.is_empty()).then(|| Self::Ask(request.to_owned()))
            }
        }
    }

    fn encode(&self) -> String {
        match self {
            Self::Toggle => "toggle".into(),
            Self::Cancel => "cancel".into(),
            Self::Quit => "quit".into(),
            // One line per command, whatever the text has.
            Self::Ask(text) if text.contains(['\n', '\r']) => {
                format!("ask-json {}", Value::from(text.as_str()))
            }
            Self::Ask(text) => format!("ask {text}"),
        }
    }
}

fn socket_path() -> PathBuf {
    config::runtime_dir().join("reca.sock")
}

pub async fn bind() -> Result<UnixListener> {
    let path = socket_path();
    if UnixStream::connect(&path).await.is_ok() {
        bail!("RECA is already running");
    }
    let _ = std::fs::remove_file(&path); // A stale socket from a crash.
    UnixListener::bind(&path).with_context(|| format!("listening on {}", path.display()))
}

/// The daemon services that answer JSON requests on the socket.
#[derive(Clone, Default)]
pub struct Services {
    pub computer: Option<Arc<Computer>>,
    pub intuition: Option<Intuition>,
    pub desktop: Option<Desktop>,
    pub discord: Option<Discord>,
}

/// Whoever sent a request, as long as they wait for the reply.
pub struct Caller(OwnedWriteHalf);

impl Caller {
    #[cfg(test)]
    pub fn test() -> Self {
        let (ours, _) = UnixStream::pair().expect("a pair of sockets");
        Self(ours.into_split().1)
    }

    /// Resolves once they are gone (a cancelled task's tools are stopped).
    /// One that only finished sending is still there.
    pub async fn gone(&self) {
        while let Ok(ready) = self.0.ready(Interest::WRITABLE).await {
            if ready.is_write_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
}

pub async fn serve(
    listener: UnixListener,
    commands: mpsc::UnboundedSender<Command>,
    services: Services,
) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                // Too many open files, for example; that passes.
                eprintln!("reca: could not take a request: {error}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let commands = commands.clone();
        let services = services.clone();
        tokio::spawn(async move {
            let (read, write) = stream.into_split();
            let mut caller = Caller(write);
            let mut lines = BufReader::new(read).lines();
            if let Ok(Some(line)) = lines.next_line().await {
                let json_request = ["computer", "intuition", "desktop", "discord"]
                    .into_iter()
                    .find_map(|service| {
                        line.strip_prefix(service)
                            .and_then(|rest| rest.strip_prefix(' '))
                            .map(|request| (service, request))
                    });
                if let Some((service, request)) = json_request {
                    let reply = json_reply(&services, service, request, &caller).await;
                    let _ = caller.0.write_all(format!("{reply}\n").as_bytes()).await;
                    return;
                }
                let reply = match Command::parse(&line) {
                    Some(command) => {
                        let _ = commands.send(command);
                        "ok\n".to_owned()
                    }
                    None => format!("unknown command {:?}\n", line.trim()),
                };
                let _ = caller.0.write_all(reply.as_bytes()).await;
            }
        });
    }
}

async fn json_reply(services: &Services, service: &str, request: &str, caller: &Caller) -> Value {
    let request = match serde_json::from_str::<Value>(request) {
        Ok(request) => request,
        Err(error) => return json!({"ok": false, "error": format!("malformed request: {error}")}),
    };
    let result = match service {
        "computer" => match &services.computer {
            Some(computer) => computer.handle(&request).await,
            None => Err(anyhow::anyhow!(
                "computer use is disabled in RECA's settings ([computer] enabled)"
            )),
        },
        "desktop" => match &services.desktop {
            Some(desktop) => desktop.handle(&request, caller).await,
            None => Err(anyhow::anyhow!("RECA's desktop services aren't running")),
        },
        "discord" => match &services.discord {
            Some(discord) => discord.handle(&request).await,
            None => Err(anyhow::anyhow!("RECA's Discord service isn't running")),
        },
        _ => match &services.intuition {
            Some(intuition) => intuition.manage(request).await,
            None => Err(anyhow::anyhow!(intuition::DISABLED)),
        },
    };
    match result {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(error) => json!({"ok": false, "error": format!("{error:#}")}),
    }
}

async fn json_request(service: &str, request: &Value) -> Result<Value> {
    let mut stream = UnixStream::connect(socket_path())
        .await
        .context("RECA is not running")?;
    stream
        .write_all(format!("{service} {request}\n").as_bytes())
        .await?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).await?;
    let reply: Value = serde_json::from_str(&reply).context("unexpected reply from RECA")?;
    if reply["ok"].as_bool() == Some(true) {
        Ok(reply["result"].clone())
    } else {
        bail!(
            "{}",
            reply["error"].as_str().unwrap_or("the request failed")
        )
    }
}

/// Sends a computer-use request to the running daemon (used by `reca mcp`).
pub async fn computer(request: &Value) -> Result<Value> {
    json_request("computer", request).await
}

/// Clipboard writes, music and panels (used by `reca mcp`).
pub async fn desktop(request: &Value) -> Result<Value> {
    json_request("desktop", request).await
}

/// Messages to Discord, and whether the current request came from there.
pub async fn discord(request: &Value) -> Result<Value> {
    json_request("discord", request).await
}

/// Manages triggers or reports an event to Intuition.
pub async fn intuition(request: &Value) -> Result<Value> {
    json_request("intuition", request).await
}

pub async fn send(command: Command) -> Result<()> {
    let mut stream = UnixStream::connect(socket_path())
        .await
        .context("RECA is not running")?;
    stream
        .write_all(format!("{}\n", command.encode()).as_bytes())
        .await?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).await?;
    if reply.trim() != "ok" {
        bail!("{}", reply.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callers_are_gone_only_when_they_hang_up() {
        let (mut theirs, ours) = UnixStream::pair().unwrap();
        let caller = Caller(ours.into_split().1);
        // socat and the like finish sending, then wait for the reply.
        theirs.shutdown().await.unwrap();
        let wait = Duration::from_millis(700);
        assert!(tokio::time::timeout(wait, caller.gone()).await.is_err());
        drop(theirs);
        assert!(tokio::time::timeout(wait, caller.gone()).await.is_ok());
    }

    #[test]
    fn commands_round_trip_as_single_lines() {
        for command in [
            Command::Toggle,
            Command::Cancel,
            Command::Quit,
            Command::Ask("open the browser".into()),
        ] {
            assert_eq!(Command::parse(&command.encode()), Some(command));
        }
        assert_eq!(
            Command::parse(&Command::Ask("def f():\n    \"two\"  # lines\n".into()).encode()),
            Some(Command::Ask("def f():\n    \"two\"  # lines".into()))
        );
        assert!(
            !Command::Ask("two\r\nlines".into())
                .encode()
                .contains(['\n', '\r'])
        );
        assert_eq!(Command::parse("ask-json \" \""), None);
        assert_eq!(Command::parse("ask-json oops"), None);
        assert_eq!(Command::parse("ask   "), None);
        assert_eq!(Command::parse("dance"), None);
    }
}
