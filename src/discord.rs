//! RECA on Discord: a bot that takes direct messages. What a message can do
//! depends on who sent it (`[discord]` in the settings): admins talk to the
//! same agent as the hotkey, friends get their own locked-down chat
//! (`friends.rs`). Everyone else gets no answer: the bot forwards what they
//! write to the owner, and no Claude ever sees it.
//!
//! The bot starts when `~/.config/reca/discord-token` exists.

use crate::{
    agent::{Current, Origin},
    config::{self, Access},
    context,
    friends::{Admission, Friends},
    transcribe::Transcriber,
    web,
};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::mpsc, task::JoinHandle};
use twilight_gateway::{
    ConfigBuilder, Event, EventTypeFlags, Intents, Shard, ShardId, StreamExt as _,
};
use twilight_http::{Client, error::ErrorType, request::channel::reaction::RequestReactionType};
use twilight_model::{
    channel::{Attachment, Message, message::AllowedMentions},
    http::attachment::Attachment as Upload,
    id::{
        Id,
        marker::{ChannelMarker, MessageMarker},
    },
    user::User,
};

/// Discord's limits for bots.
const MAX_MESSAGE_CHARS: usize = 2000;
const MAX_UPLOAD: u64 = 10 * 1024 * 1024;
const MAX_FILES: usize = 10;

const MAX_ADMIN_FILE: u64 = 200_000_000;
const MAX_FRIEND_FILE: u64 = 10_000_000;
const MAX_FRIEND_TEXT: usize = 60_000;
/// Friends share the speech model with the hotkey, so they get less of it.
const MAX_ADMIN_VOICE_SECS: f64 = 600.0;
const MAX_FRIEND_VOICE_SECS: f64 = 120.0;
/// Files admins send are deleted after a week.
const KEEP_FILES: Duration = Duration::from_secs(7 * 24 * 3600);

/// At most this many messages from one person are forwarded in a while.
const FORWARD_LIMIT: u32 = 30;
const FORWARD_WINDOW: Duration = Duration::from_secs(600);

/// How long to wait before each further try to send something, in seconds.
/// Nobody else knows of an answer, so it gets some time to arrive.
const ANSWER_RETRIES: &[u64] = &[1, 3, 10, 30, 60, 120];
/// The agent waits for these, and hears when it didn't work.
const TOOL_RETRIES: &[u64] = &[1, 3];

/// Someone who has messaged the bot, and so can be messaged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Contact {
    display: String,
    name: String,
    /// When they last wrote (Unix seconds).
    last: u64,
}

/// What the daemon hears from Discord.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// An admin asks for something.
    Request { user: u64, text: String },
    /// An admin takes it back.
    Cancel { user: u64 },
    /// Something you should see on the computer.
    Notice(String),
}

#[derive(Clone)]
pub struct Discord(Arc<Inner>);

struct Inner {
    settings: Mutex<(config::Discord, config::Agent)>,
    transcriber: Mutex<Option<Transcriber>>,
    /// Whose request the main agent is working on.
    current: Current,
    incoming: mpsc::UnboundedSender<Incoming>,
    friends: Friends,
    connection: Mutex<Option<Connection>>,
    channels: Mutex<HashMap<u64, Id<ChannelMarker>>>,
    /// Display name and user name.
    names: Mutex<HashMap<u64, (String, String)>>,
    /// Everyone who ever wrote, by user ID; kept in `contacts_path`.
    contacts: Mutex<BTreeMap<String, Contact>>,
    contacts_path: PathBuf,
    /// How much each person's messages were forwarded lately, and since when.
    forwarded: Mutex<HashMap<u64, (Instant, u32)>>,
    /// Admins' requests in progress: the latest message and "RECA is typing".
    active: Mutex<HashMap<u64, (Id<MessageMarker>, Typing)>>,
}

struct Connection {
    token: String,
    client: Arc<Client>,
    gateway: JoinHandle<()>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.gateway.abort();
    }
}

/// Shows "RECA is typing…" until dropped.
struct Typing(JoinHandle<()>);

impl Drop for Typing {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Discord {
    pub fn new(
        settings: config::Discord,
        agent: config::Agent,
        transcriber: Option<Transcriber>,
        current: Current,
        incoming: mpsc::UnboundedSender<Incoming>,
    ) -> Result<Self> {
        prepare_tls();
        let contacts_path = config::data_dir()?.join("discord-contacts.json");
        Self::with_contacts(
            settings,
            agent,
            transcriber,
            current,
            incoming,
            contacts_path,
        )
    }

    fn with_contacts(
        settings: config::Discord,
        agent: config::Agent,
        transcriber: Option<Transcriber>,
        current: Current,
        incoming: mpsc::UnboundedSender<Incoming>,
        contacts_path: PathBuf,
    ) -> Result<Self> {
        let contacts: BTreeMap<String, Contact> =
            config::read_json(&contacts_path).unwrap_or_else(|error| {
                eprintln!("reca: Discord contacts: {error:#}");
                BTreeMap::new()
            });
        let names = contacts
            .iter()
            .filter_map(|(user, contact)| {
                let names = (contact.display.clone(), contact.name.clone());
                Some((user.parse().ok()?, names))
            })
            .collect();
        Ok(Self(Arc::new(Inner {
            settings: Mutex::new((settings, agent)),
            transcriber: Mutex::new(transcriber),
            current,
            incoming,
            friends: Friends::load()?,
            connection: Mutex::new(None),
            channels: Mutex::new(HashMap::new()),
            names: Mutex::new(names),
            contacts: Mutex::new(contacts),
            contacts_path,
            forwarded: Mutex::new(HashMap::new()),
            active: Mutex::new(HashMap::new()),
        })))
    }

    pub fn set_settings(&self, settings: config::Discord, agent: config::Agent) {
        *lock(&self.0.settings) = (settings, agent);
    }

    pub fn set_transcriber(&self, transcriber: Transcriber) {
        *lock(&self.0.transcriber) = Some(transcriber);
    }

    /// Connects, reconnects or disconnects to match the saved token.
    pub fn sync_token(&self) {
        let token = config::read_secret(config::DISCORD_TOKEN);
        let mut connection = lock(&self.0.connection);
        if connection.as_ref().map(|c| c.token.as_str()) == token.as_deref() {
            return;
        }
        lock(&self.0.active).clear();
        lock(&self.0.channels).clear();
        *connection = token.map(|token| {
            let client = Arc::new(client(&token));
            let gateway = tokio::spawn(self.clone().listen(client.clone(), token.clone()));
            Connection {
                token,
                client,
                gateway,
            }
        });
    }

    fn client(&self) -> Result<Arc<Client>> {
        lock(&self.0.connection)
            .as_ref()
            .map(|connection| connection.client.clone())
            .context("Discord isn't set up yet: save the bot's token with `reca discord-token`")
    }

    fn access(&self, user: u64) -> Access {
        lock(&self.0.settings).0.access(user)
    }

    fn notice(&self, text: String) {
        let _ = self.0.incoming.send(Incoming::Notice(text));
    }

    async fn listen(self, client: Arc<Client>, token: String) {
        clean_inbox();
        // One queue per person keeps their messages in order.
        let mut people: HashMap<u64, mpsc::UnboundedSender<Box<Message>>> = HashMap::new();
        loop {
            match client.current_user().await {
                Ok(response) => {
                    if let Ok(me) = response.model().await {
                        eprintln!("reca: connected to Discord as {}", me.name);
                    }
                }
                Err(error) if is_unauthorized(&error) => {
                    self.notice(
                        "Discord refused the bot's token; save a new one with `reca discord-token`"
                            .into(),
                    );
                    return;
                }
                // Probably offline; the gateway keeps trying by itself.
                Err(error) => eprintln!("reca: Discord: {error}"),
            }
            self.learn_names(&client).await;
            // Direct messages only, which need none of the privileged intents.
            let mut settings = ConfigBuilder::new(token.clone(), Intents::DIRECT_MESSAGES);
            if let Some(host) = test_server() {
                settings = settings.proxy_url(format!("ws://{host}"));
            }
            let mut shard = Shard::with_config(ShardId::ONE, settings.build());
            let mut failing = false;
            while let Some(event) = shard.next_event(EventTypeFlags::MESSAGE_CREATE).await {
                match event {
                    Ok(Event::MessageCreate(message)) => {
                        failing = false;
                        let message = message.message;
                        if message.guild_id.is_some() || message.author.bot {
                            continue;
                        }
                        let user = message.author.id.get();
                        if self.access(user) == Access::Block {
                            continue;
                        }
                        let queue = people.entry(user).or_insert_with(|| {
                            let (queue, messages) = mpsc::unbounded_channel();
                            tokio::spawn(self.clone().converse(user, messages));
                            queue
                        });
                        let _ = queue.send(Box::new(message));
                    }
                    Ok(_) => failing = false,
                    // Once per outage; twilight reconnects with a backoff.
                    Err(error) if !failing => {
                        failing = true;
                        eprintln!("reca: Discord connection: {error}");
                    }
                    Err(_) => {}
                }
            }
            eprintln!("reca: Discord closed the connection; trying again in 30 s");
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }

    async fn learn_names(&self, client: &Client) {
        let people = lock(&self.0.settings).0.people();
        for user in people {
            if lock(&self.0.names).contains_key(&user) {
                continue;
            }
            match client.user(Id::new(user)).await {
                Ok(response) => {
                    if let Ok(found) = response.model().await {
                        self.remember_name(&found);
                    }
                }
                Err(error) => eprintln!("reca: Discord user {user}: {error}"),
            }
        }
    }

    fn remember_name(&self, user: &User) -> String {
        let display = user.global_name.clone().unwrap_or(user.name.clone());
        lock(&self.0.names).insert(user.id.get(), (display.clone(), user.name.clone()));
        display
    }

    fn remember_contact(&self, user: &User, display: &str) {
        let contact = Contact {
            display: display.to_owned(),
            name: user.name.clone(),
            last: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        };
        let mut contacts = lock(&self.0.contacts);
        contacts.insert(user.id.to_string(), contact);
        let saved = serde_json::to_vec_pretty(&*contacts)
            .context("encoding")
            .and_then(|bytes| config::write_atomic(&self.0.contacts_path, &bytes));
        if let Err(error) = saved {
            eprintln!("reca: could not save Discord contacts: {error:#}");
        }
    }

    /// Passes a message on to the owner, word for word. No Claude is
    /// involved, and the sender gets no answer.
    async fn forward(&self, user: u64, name: &str, message: &Message) -> Result<()> {
        let owner = lock(&self.0.settings).0.owner();
        let owner = owner.context("no [discord] owner to forward it to")?;
        let count = {
            let mut forwarded = lock(&self.0.forwarded);
            let recent = forwarded.entry(user).or_insert((Instant::now(), 0));
            if recent.0.elapsed() > FORWARD_WINDOW {
                *recent = (Instant::now(), 0);
            }
            recent.1 += 1;
            recent.1
        };
        let who = format!("**{}** (@{})", escape(name), escape(&message.author.name));
        let intro = format!("{who} wrote:");
        if count == FORWARD_LIMIT + 1 {
            let text = format!(
                "{who} is sending a lot, so I'm skipping their messages for a while. To silence \
                 them for good, set `{user} = \"block\"` under `[discord.users]`."
            );
            return self.say(owner, &text).await;
        }
        if count > FORWARD_LIMIT {
            return Ok(());
        }
        for part in report(&intro, message, MAX_MESSAGE_CHARS) {
            self.say(owner, &part).await?;
        }
        Ok(())
    }

    /// Handles one person's messages, one after another.
    async fn converse(self, user: u64, mut messages: mpsc::UnboundedReceiver<Box<Message>>) {
        while let Some(message) = messages.recv().await {
            lock(&self.0.channels).insert(user, message.channel_id);
            let name = self.remember_name(&message.author);
            self.remember_contact(&message.author, &name);
            let result = match self.access(user) {
                Access::Block => Ok(()),
                Access::Ignore => self.forward(user, &name, &message).await,
                Access::Admin => self.admin_message(user, &name, &message).await,
                Access::Friend => self.friend_message(user, &name, &message).await,
            };
            if let Err(error) = result {
                eprintln!("reca: Discord message from {name}: {error:#}");
            }
        }
    }

    async fn admin_message(&self, user: u64, name: &str, message: &Message) -> Result<()> {
        let word = message.content.trim().to_lowercase();
        if message.attachments.is_empty() && (word == "stop" || word == "cancel") {
            if lock(&self.0.active).contains_key(&user) {
                let _ = self.0.incoming.send(Incoming::Cancel { user });
                return Ok(());
            }
            return self.say(user, "Nothing is running.").await;
        }
        let typing = self.typing(message.channel_id)?;
        let text = match self.admin_text(name, user, message).await {
            Ok(text) => text,
            Err(error) => {
                drop(typing);
                return self.say(user, &format!("⚠️ {error:#}")).await;
            }
        };
        lock(&self.0.active).insert(user, (message.id, typing));
        let _ = self.0.incoming.send(Incoming::Request { user, text });
        Ok(())
    }

    async fn admin_text(&self, name: &str, user: u64, message: &Message) -> Result<String> {
        let now = context::clock();
        let mut parts = vec![format!("[Discord DM from {name}, user ID {user}, {now}]")];
        parts.extend(quoted(message));
        if !message.content.trim().is_empty() {
            parts.push(message.content.trim().to_owned());
        }
        if !message.attachments.is_empty() {
            // RECA may stay connected for longer than files are kept.
            clean_inbox();
        }
        let inbox = inbox()?.join(message.id.to_string());
        let mut files = Vec::new();
        for (index, attachment) in message.attachments.iter().enumerate() {
            let path = inbox.join(file_name(index, &attachment.filename));
            if attachment.size > MAX_ADMIN_FILE {
                bail!("{} is too large.", attachment.filename);
            }
            fetch(&attachment.url, &path, MAX_ADMIN_FILE)
                .await
                .with_context(|| format!("I couldn't download {}", attachment.filename))?;
            if is_voice(attachment) {
                parts.push(
                    self.hear(attachment, &path, MAX_ADMIN_VOICE_SECS)
                        .await
                        .context("I couldn't understand that voice message")?,
                );
                let _ = std::fs::remove_file(&path);
            } else {
                files.push(format!(
                    "- {} ({}, {} KB)",
                    path.display(),
                    attachment.content_type.as_deref().unwrap_or("unknown type"),
                    attachment.size.div_ceil(1000),
                ));
            }
        }
        if !files.is_empty() {
            parts.push(format!(
                "[Files they attached, saved here for a week]\n{}",
                files.join("\n")
            ));
        }
        if parts.len() == 1 {
            bail!("I can read text, pictures, files and voice messages.");
        }
        Ok(parts.join("\n"))
    }

    async fn friend_message(&self, user: u64, name: &str, message: &Message) -> Result<()> {
        let (limit, agent) = {
            let settings = lock(&self.0.settings);
            (settings.0.friend_messages_per_day, settings.1.clone())
        };
        match self.0.friends.admit(user, limit) {
            Admission::Welcome => {}
            Admission::LimitReached => {
                let text = format!(
                    "That's all {limit} messages for today. Talk to you tomorrow! (´・ω・)ﾉ"
                );
                return self.say(user, &text).await;
            }
            Admission::Silent => return Ok(()),
        }
        let typing = self.typing(message.channel_id)?;
        let content = match self.friend_content(message).await {
            Ok(content) => content,
            Err(error) => {
                drop(typing);
                self.0.friends.refund(user);
                return self.say(user, &format!("⚠️ {error}")).await;
            }
        };
        let answer = self.0.friends.chat(&agent, user, name, content).await;
        drop(typing);
        match answer {
            Ok(Some(reply)) => self.say(user, &reply).await,
            Ok(None) => Ok(()),
            Err(error) => {
                // The details may say things about this computer.
                self.0.friends.refund(user);
                self.say(user, "I can't answer right now, try again later (｡•́︿•̀｡)")
                    .await?;
                Err(error)
            }
        }
    }

    /// A friend's message as Claude content blocks. Nothing they send stays
    /// on the computer.
    async fn friend_content(&self, message: &Message) -> Result<Vec<Value>> {
        let mut words: Vec<String> = quoted(message).into_iter().collect();
        if !message.content.trim().is_empty() {
            words.push(message.content.trim().to_owned());
        }
        let mut blocks = Vec::new();
        let directory = inbox()?.join(message.id.to_string());
        let result: Result<()> = async {
            for (index, attachment) in message.attachments.iter().enumerate() {
                let path = directory.join(file_name(index, &attachment.filename));
                self.friend_file(attachment, &path, &mut words, &mut blocks)
                    .await?;
            }
            Ok(())
        }
        .await;
        let _ = std::fs::remove_dir_all(&directory);
        result?;
        if words.is_empty() && blocks.is_empty() {
            bail!("I can read text, pictures, files and voice messages.");
        }
        if !words.is_empty() {
            blocks.push(json!({"type": "text", "text": words.join("\n\n")}));
        }
        Ok(blocks)
    }

    async fn friend_file(
        &self,
        attachment: &Attachment,
        path: &Path,
        words: &mut Vec<String>,
        blocks: &mut Vec<Value>,
    ) -> Result<()> {
        let name = &attachment.filename;
        let kind = attachment.content_type.as_deref().unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default().trim();
        let is_image = matches!(
            kind,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        );
        if !is_image && attachment.size > MAX_FRIEND_FILE {
            bail!("{name} is too large.");
        }
        let url = if is_image {
            preview_url(attachment)
        } else {
            attachment.url.clone()
        };
        let failed = || anyhow!("I couldn't open {name}.");
        if let Err(error) = fetch(&url, path, MAX_FRIEND_FILE).await {
            eprintln!("reca: Discord attachment: {error:#}");
            return Err(failed());
        }
        if is_voice(attachment) {
            match self.hear(attachment, path, MAX_FRIEND_VOICE_SECS).await {
                Ok(text) => words.push(text),
                Err(error) => {
                    eprintln!("reca: Discord voice message: {error:#}");
                    bail!(
                        "I couldn't understand that voice message (they can be up to {} seconds).",
                        MAX_FRIEND_VOICE_SECS
                    );
                }
            }
            return Ok(());
        }
        let bytes = std::fs::read(path).map_err(|_| failed())?;
        let source = |media_type: &str| {
            json!({
                "type": "base64",
                "media_type": media_type,
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
            })
        };
        if is_image {
            blocks.push(json!({"type": "image", "source": source(kind)}));
        } else if kind == "application/pdf" {
            blocks.push(json!({"type": "document", "source": source(kind)}));
        } else if let Ok(text) = std::str::from_utf8(&bytes) {
            let shown: String = text.chars().take(MAX_FRIEND_TEXT).collect();
            let cut = if shown.len() < text.len() {
                "\n[cut off here]"
            } else {
                ""
            };
            words.push(format!("[File {name}]\n{shown}{cut}\n[End of file]"));
        } else {
            bail!("I can't read {name}; pictures, PDFs and text files work.");
        }
        Ok(())
    }

    async fn hear(&self, attachment: &Attachment, path: &Path, max_secs: f64) -> Result<String> {
        if attachment.duration_secs.unwrap_or(0.0) > max_secs {
            bail!("it's longer than {max_secs} seconds");
        }
        let transcriber = lock(&self.0.transcriber)
            .clone()
            .context("the speech model isn't available")?;
        let audio = decode(path, max_secs).await?;
        let text = transcriber.transcribe(audio).await?;
        if text.trim().is_empty() {
            bail!("no speech in it");
        }
        Ok(text)
    }

    fn typing(&self, channel: Id<ChannelMarker>) -> Result<Typing> {
        let client = self.client()?;
        Ok(Typing(tokio::spawn(async move {
            // Discord shows it for 10 seconds at a time. Not forever, should
            // an answer never come.
            for _ in 0..450 {
                let _ = client.create_typing_trigger(channel).await;
                tokio::time::sleep(Duration::from_secs(8)).await;
            }
        })))
    }

    /// The main agent finished an admin's request. `None`: it had nothing
    /// to add, so a check mark says it's done.
    pub fn replied(&self, user: u64, reply: Option<String>) {
        let active = lock(&self.0.active).remove(&user);
        let discord = self.clone();
        tokio::spawn(async move {
            let message = active.map(|(message, _typing)| message);
            let result = match (reply, message) {
                (Some(reply), _) => discord.say(user, &reply).await,
                (None, Some(message)) => discord.check(user, message).await,
                (None, None) => Ok(()),
            };
            if let Err(error) = result {
                eprintln!("reca: could not answer on Discord: {error:#}");
            }
        });
    }

    async fn check(&self, user: u64, message: Id<MessageMarker>) -> Result<()> {
        let channel = self.channel(user, ANSWER_RETRIES).await?;
        let client = self.client()?;
        let done = RequestReactionType::Unicode { name: "✅" };
        let mut retries = Retries::new(ANSWER_RETRIES);
        loop {
            match client.create_reaction(channel, message, &done).await {
                Err(error) if retries.wait(&error).await => {}
                result => return result.map(|_| ()).map_err(explain),
            }
        }
    }

    async fn channel(&self, user: u64, retries: &[u64]) -> Result<Id<ChannelMarker>> {
        if let Some(channel) = lock(&self.0.channels).get(&user) {
            return Ok(*channel);
        }
        let client = self.client()?;
        let mut retries = Retries::new(retries);
        let response = loop {
            match client.create_private_channel(Id::new(user)).await {
                Err(error) if retries.wait(&error).await => {}
                result => break result,
            }
        };
        let channel = response.map_err(explain)?.model().await?.id;
        lock(&self.0.channels).insert(user, channel);
        Ok(channel)
    }

    async fn say(&self, user: u64, text: &str) -> Result<()> {
        self.post(user, text, &[], ANSWER_RETRIES).await
    }

    /// Sends a message, split up when it's longer than Discord allows. Files
    /// go with the last part.
    async fn post(&self, user: u64, text: &str, files: &[Upload], retries: &[u64]) -> Result<()> {
        let client = self.client()?;
        let channel = self.channel(user, retries).await?;
        // RECA never pings anyone, whatever the text says.
        let quiet = AllowedMentions::default();
        let parts = split_message(text, MAX_MESSAGE_CHARS);
        let count = parts.len().max(1);
        for index in 0..count {
            let mut retries = Retries::new(retries);
            loop {
                let mut message = client
                    .create_message(channel)
                    .allowed_mentions(Some(&quiet));
                if let Some(part) = parts.get(index) {
                    message = message.content(part);
                }
                if index + 1 == count && !files.is_empty() {
                    message = message.attachments(files);
                }
                match message.await {
                    Err(error) if retries.wait(&error).await => {}
                    result => break result,
                }
            }
            .map_err(explain)?;
        }
        Ok(())
    }

    /// Whether the agent is working for someone on Discord, who can't see or
    /// approve anything on this computer.
    fn is_remote(&self) -> bool {
        *lock(&self.0.current) != Origin::Desktop
    }

    /// Requests from the agents' tools.
    pub async fn handle(&self, request: &Value) -> Result<Value> {
        match request["op"].as_str().unwrap_or_default() {
            "remote" => Ok(json!({"remote": self.is_remote()})),
            "send" => {
                let user = self.recipient(request["to"].as_str())?;
                self.send(user, request, true).await?;
                Ok(json!({"to": self.full_name(user)}))
            }
            // From a friend's chat: only to themselves, and only pictures.
            "friend_image" => {
                let user = request["user"].as_u64().context("no user given")?;
                if matches!(self.access(user), Access::Block | Access::Ignore) {
                    bail!("this user may not use RECA");
                }
                let request = json!({
                    "text": request["caption"],
                    "image_urls": [request["url"]],
                });
                self.send(user, &request, false).await?;
                Ok(json!({"to": self.name(user)}))
            }
            other => bail!("unknown Discord operation {other:?}"),
        }
    }

    async fn send(&self, user: u64, request: &Value, local_files: bool) -> Result<()> {
        let text = request["text"].as_str().unwrap_or_default().trim();
        let list = |key: &str| -> Vec<String> {
            let items = request[key].as_array().into_iter().flatten();
            items
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        let mut uploads: Vec<(String, Vec<u8>)> = Vec::new();
        if local_files {
            for file in list("files") {
                uploads.push(read_upload(Path::new(&file))?);
            }
        }
        for url in list("image_urls") {
            uploads.push(download_image(&url).await?);
        }
        if text.is_empty() && uploads.is_empty() {
            bail!("nothing to send: give text, files or image_urls");
        }
        if uploads.len() > MAX_FILES {
            bail!("Discord takes at most {MAX_FILES} files at once");
        }
        let total: usize = uploads.iter().map(|(_, bytes)| bytes.len()).sum();
        if total as u64 > MAX_UPLOAD {
            bail!(
                "that's {} MB; Discord takes at most {} MB per message. Send a smaller or compressed version, or fewer files at once",
                total / 1024 / 1024 + 1,
                MAX_UPLOAD / 1024 / 1024
            );
        }
        let uploads: Vec<Upload> = uploads
            .into_iter()
            .zip(1..)
            .map(|((name, bytes), id)| Upload::from_bytes(name, bytes, id))
            .collect();
        self.post(user, text, &uploads, TOOL_RETRIES).await
    }

    fn name(&self, user: u64) -> String {
        lock(&self.0.names)
            .get(&user)
            .map_or_else(|| user.to_string(), |(display, _)| display.clone())
    }

    /// With the user name, which nobody else can have.
    fn full_name(&self, user: u64) -> String {
        match lock(&self.0.names).get(&user) {
            Some((display, name)) => format!("{display} (@{name}, {user})"),
            None => user.to_string(),
        }
    }

    /// Whom to send to: anyone listed in the settings or who has messaged the
    /// bot, by name or ID; by default whoever the agent is talking to on
    /// Discord, or else the owner.
    fn recipient(&self, to: Option<&str>) -> Result<u64> {
        let settings = lock(&self.0.settings).0.clone();
        let Some(to) = to.map(str::trim).filter(|to| !to.is_empty()) else {
            return match *lock(&self.0.current) {
                Origin::Discord(user) => Ok(user),
                Origin::Desktop => settings
                    .owner()
                    .context("set your Discord user ID as [discord] owner in config.toml first"),
            };
        };
        let mut people = settings.people();
        let mut wrote: Vec<(u64, u64)> = lock(&self.0.contacts)
            .iter()
            .filter_map(|(user, contact)| Some((contact.last, user.parse().ok()?)))
            .filter(|(_, user)| !people.contains(user) && settings.access(*user) != Access::Block)
            .collect();
        wrote.sort_unstable_by(|a, b| b.cmp(a)); // The latest first.
        people.extend(wrote.into_iter().map(|(_, user)| user));

        let names = lock(&self.0.names).clone();
        // Anyone can take someone else's display name, but not their user
        // name or ID, so a name that fits several people is no answer.
        let wanted = to.trim_start_matches('@').to_lowercase();
        let only_user_name = to.starts_with('@');
        let matching: Vec<u64> = people
            .iter()
            .copied()
            .filter(|user| {
                user.to_string() == wanted
                    || names.get(user).is_some_and(|(display, name)| {
                        name.to_lowercase() == wanted
                            || (!only_user_name && display.to_lowercase() == wanted)
                    })
            })
            .collect();
        let list = |users: &[u64]| {
            let names: Vec<String> = users
                .iter()
                .take(30)
                .map(|user| self.full_name(*user))
                .collect();
            names.join(", ")
        };
        match matching.as_slice() {
            [user] => Ok(*user),
            [] => bail!(
                "nobody called {to:?} has messaged RECA or is listed in [discord.users]. It can \
                 message: {}",
                list(&people)
            ),
            several => bail!(
                "{to:?} could be any of: {}. Ask the user which one, then use the ID",
                list(several)
            ),
        }
    }
}

/// Shows text as it is instead of as Markdown.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\*_~`|[]()<>#:@".contains(c) {
            out.push('\\');
        }
        out.push(if c == '\n' { ' ' } else { c });
    }
    out
}

/// A message as a quote, in parts of at most `limit` characters that each
/// start with `intro`. Every line is marked, so nothing in it can pass for
/// RECA's own words.
fn report(intro: &str, message: &Message, limit: usize) -> Vec<String> {
    let room = limit.saturating_sub(intro.chars().count() + 1).max(100);
    let mut lines: Vec<String> = Vec::new();
    for line in message.content.lines() {
        let line: Vec<char> = line.chars().collect();
        if line.is_empty() {
            lines.push("> ".into());
        }
        // Lines too long for one part go on in the next, marked again.
        for piece in line.chunks(room - 2) {
            lines.push(format!("> {}", piece.iter().collect::<String>()));
        }
    }
    for attachment in &message.attachments {
        let kind = if is_voice(attachment) {
            "voice message"
        } else {
            &attachment.filename
        };
        lines.push(format!("> [{}]({})", escape(kind), attachment.url));
    }
    for sticker in &message.sticker_items {
        lines.push(format!("> (sticker: {})", escape(&sticker.name)));
    }
    if lines.is_empty() {
        lines.push("> (something I can't show, like a forwarded message)".into());
    }
    let mut parts: Vec<String> = Vec::new();
    let mut size = limit;
    for line in lines {
        let length = line.chars().count() + 1;
        if size + length > limit {
            parts.push(intro.to_owned());
            size = intro.chars().count();
        }
        size += length;
        if let Some(part) = parts.last_mut() {
            part.push('\n');
            part.push_str(&line);
        }
    }
    parts
}

/// Picks rustls's crypto, needed once per process before connecting.
/// *ring* is deprecated there for lacking post-quantum key exchange; the
/// alternative (aws-lc) would add a large C library to the build.
#[allow(deprecated)]
fn prepare_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn client(token: &str) -> Client {
    prepare_tls();
    match test_server() {
        Some(host) => Client::builder()
            .token(token.to_owned())
            .proxy(host, true)
            .build(),
        None => Client::new(token.to_owned()),
    }
}

/// `host:port` of a stand-in for Discord. Debug builds only, so a stray
/// variable can't send the real bot's token elsewhere.
fn test_server() -> Option<String> {
    cfg!(debug_assertions)
        .then(|| std::env::var("RECA_DISCORD_TEST_SERVER").ok())
        .flatten()
}

/// Checks a bot token and returns the bot's name.
pub async fn check_token(token: &str) -> Result<String> {
    match client(token).current_user().await {
        Ok(response) => Ok(response.model().await?.name),
        Err(error) if is_unauthorized(&error) => bail!("Discord doesn't accept this token"),
        Err(error) => Err(error).context("could not ask Discord about the token"),
    }
}

fn is_unauthorized(error: &twilight_http::Error) -> bool {
    match error.kind() {
        ErrorType::Unauthorized => true,
        ErrorType::Response { status, .. } => status.get() == 401,
        _ => false,
    }
}

/// Further tries while Discord can't be reached or has trouble itself: the
/// network is down for a moment, or the connection from before the computer
/// slept is dead.
struct Retries<'a>(std::slice::Iter<'a, u64>);

impl<'a> Retries<'a> {
    fn new(delays: &'a [u64]) -> Self {
        Self(delays.iter())
    }

    /// Waits until it's time for the next try, if there should be one.
    async fn wait(&mut self, error: &twilight_http::Error) -> bool {
        if !passes(error) {
            return false;
        }
        let Some(delay) = self.0.next() else {
            return false;
        };
        eprintln!("reca: Discord: {error}; trying again in {delay} s");
        tokio::time::sleep(Duration::from_secs(*delay)).await;
        true
    }
}

fn passes(error: &twilight_http::Error) -> bool {
    match error.kind() {
        ErrorType::RequestError | ErrorType::RequestTimedOut | ErrorType::RequestCanceled => true,
        ErrorType::Response { status, .. } => status.get() >= 500,
        _ => false,
    }
}

fn explain(error: twilight_http::Error) -> anyhow::Error {
    // 50007: Cannot send messages to this user.
    if error.to_string().contains("50007") {
        return anyhow!(
            "Discord won't deliver DMs to this user: they must share a server with the bot and allow DMs from its members"
        );
    }
    anyhow!("Discord refused: {error}")
}

/// The message someone replied to, shortened.
fn quoted(message: &Message) -> Option<String> {
    let quoted = message.referenced_message.as_ref()?;
    let text = quoted
        .content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        return None;
    }
    let whose = if quoted.author.bot {
        "your"
    } else {
        "their own"
    };
    let short: String = text.chars().take(300).collect();
    let dots = if short.len() < text.len() { "…" } else { "" };
    Some(format!("[In reply to {whose} message: \"{short}{dots}\"]"))
}

fn is_voice(attachment: &Attachment) -> bool {
    attachment.waveform.is_some()
}

/// Discord scales pictures down on request, which saves Claude usage.
fn preview_url(attachment: &Attachment) -> String {
    const LONGEST: u64 = 1200;
    let (Some(width), Some(height)) = (attachment.width, attachment.height) else {
        return attachment.url.clone();
    };
    let longest = width.max(height);
    if longest <= LONGEST {
        return attachment.url.clone();
    }
    let scaled = |side: u64| (side * LONGEST / longest).max(1);
    let base = attachment.proxy_url.trim_end_matches(['&', '?']);
    let separator = if base.contains('?') { '&' } else { '?' };
    format!(
        "{base}{separator}width={}&height={}",
        scaled(width),
        scaled(height)
    )
}

fn inbox() -> Result<PathBuf> {
    Ok(config::data_dir()?.join("discord-files"))
}

/// Deletes files from messages that are older than a week.
fn clean_inbox() {
    if let Ok(inbox) = inbox() {
        clean(&inbox);
    }
}

fn clean(inbox: &Path) {
    let Ok(entries) = std::fs::read_dir(inbox) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| SystemTime::now().duration_since(at).unwrap_or_default() > KEEP_FILES);
        if old && let Err(error) = std::fs::remove_dir_all(entry.path()) {
            eprintln!("reca: cleaning up Discord files: {error}");
        }
    }
}

/// A sender's file name, made safe to use on disk.
fn file_name(index: usize, name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Keep the end, where the extension is.
    let skip = safe.chars().count().saturating_sub(80);
    let safe: String = safe.chars().skip(skip).collect();
    let safe = safe.trim_start_matches('.');
    if index == 0 && !safe.is_empty() {
        safe.to_owned()
    } else {
        format!("{}-{safe}", index + 1)
    }
}

async fn fetch(url: &str, path: &Path, max_bytes: u64) -> Result<()> {
    let parent = path.parent().context("path has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    web::download(url, path, max_bytes).await?;
    Ok(())
}

/// Decodes a Discord voice message (Ogg Opus) to what Whisper wants.
async fn decode(path: &Path, max_secs: f64) -> Result<Vec<f32>> {
    let ffmpeg = option_env!("RECA_FFMPEG").unwrap_or("ffmpeg");
    let output = tokio::process::Command::new(ffmpeg)
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
        ])
        .args(["-f", "ogg", "-i"])
        .arg(path)
        .args(["-vn", "-t", &max_secs.to_string()])
        .args(["-ac", "1", "-ar", &crate::audio::SAMPLE_RATE.to_string()])
        .args(["-f", "f32le", "pipe:1"])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(60), output)
        .await
        .context("decoding the voice message took too long")?
        .with_context(|| format!("could not run {ffmpeg}"))?;
    if !output.status.success() {
        bail!(
            "decoding the voice message failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output
        .stdout
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect())
}

fn read_upload(path: &Path) -> Result<(String, Vec<u8>)> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("reading {}", path.display()))?
        .len();
    if size > MAX_UPLOAD {
        bail!(
            "{} is {} MB; Discord takes at most {} MB. Send a smaller or compressed version",
            path.display(),
            size / 1024 / 1024 + 1,
            MAX_UPLOAD / 1024 / 1024
        );
    }
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .context("not a file")?;
    Ok((name, bytes))
}

async fn download_image(url: &str) -> Result<(String, Vec<u8>)> {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = config::runtime_dir().join(format!("reca-image-{}-{count}", std::process::id()));
    let result = async {
        let kind = web::download(url, &path, MAX_UPLOAD).await?;
        let extension = match kind.split(';').next().unwrap_or_default().trim() {
            "image/png" => "png",
            "image/jpeg" | "image/jpg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            other => bail!(
                "that link is {}, not a PNG, JPEG, GIF or WebP picture; it must point straight at the image file",
                if other.is_empty() { "unknown" } else { other }
            ),
        };
        let bytes = std::fs::read(&path)?;
        Ok((format!("picture.{extension}"), bytes))
    }
    .await;
    let _ = std::fs::remove_file(&path);
    result.with_context(|| format!("sending {url}"))
}

/// Splits text into messages of at most `limit` characters, at line breaks or
/// spaces where possible. A code block that gets cut continues as one.
fn split_message(text: &str, limit: usize) -> Vec<String> {
    const FENCE: &str = "```";
    let mut parts = Vec::new();
    let mut rest = text.trim().to_owned();
    while rest.chars().count() > limit {
        // Room to close a code block.
        let window: String = rest.chars().take(limit - 4).collect();
        let half = window.len() / 2;
        let cut = [window.rfind('\n'), window.rfind(' ')]
            .into_iter()
            .flatten()
            .find(|at| *at > half)
            .unwrap_or(window.len());
        let mut part = window[..cut].trim_end().to_owned();
        // A new line keeps its indentation, which code needs.
        let mut next = match rest[cut..].strip_prefix('\n') {
            Some(line) => line.trim_start_matches('\n').to_owned(),
            None => rest[cut..].trim_start_matches(' ').to_owned(),
        };
        let fences: Vec<&str> = part
            .lines()
            .filter(|line| line.trim_start().starts_with(FENCE))
            .collect();
        if fences.len() % 2 == 1 {
            let opening = fences.last().map_or(FENCE, |line| line.trim()).to_owned();
            // A huge "language" would leave no room for the block itself.
            let opening = if opening.len() > 20 { FENCE } else { &opening };
            next = format!("{opening}\n{next}");
            part.push_str("\n```");
        }
        parts.push(part);
        rest = next;
    }
    if !rest.is_empty() {
        parts.push(rest);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discord(settings: &str) -> (Discord, mpsc::UnboundedReceiver<Incoming>) {
        let settings: config::Discord = toml::from_str(settings).unwrap();
        let (incoming, received) = mpsc::unbounded_channel();
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let contacts = format!("reca-contacts-{}-{count}.json", std::process::id());
        prepare_tls();
        let discord = Discord::with_contacts(
            settings,
            config::Agent::default(),
            None,
            Arc::new(Mutex::new(Origin::Desktop)),
            incoming,
            std::env::temp_dir().join(contacts),
        )
        .unwrap();
        (discord, received)
    }

    #[test]
    fn files_are_kept_for_a_week() {
        let inbox = std::env::temp_dir().join(format!("reca-inbox-{}", std::process::id()));
        for (name, days) in [("old", 8), ("recent", 6)] {
            let folder = inbox.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("cat.png"), "x").unwrap();
            let at = SystemTime::now() - Duration::from_secs(days * 24 * 3600);
            let folder = std::fs::File::open(folder).unwrap();
            folder.set_modified(at).unwrap();
        }
        clean(&inbox);
        assert!(!inbox.join("old").exists() && inbox.join("recent/cat.png").exists());
        std::fs::remove_dir_all(inbox).unwrap();
    }

    #[test]
    fn long_messages_are_split_where_it_reads_well() {
        assert_eq!(split_message("  hi ", 2000), ["hi"]);
        assert!(split_message("", 2000).is_empty());
        let text = "word ".repeat(1000);
        let parts = split_message(&text, 2000);
        assert!(parts.iter().all(|part| part.chars().count() <= 2000));
        assert!(parts.iter().all(|part| part.ends_with("word")));
        assert_eq!(parts.join(" ").split(' ').count(), 1000);
        // No break to use, and characters wider than a byte.
        let parts = split_message(&"é".repeat(4500), 2000);
        assert_eq!(parts.concat().chars().count(), 4500);
    }

    #[test]
    fn a_split_code_block_stays_one() {
        let text = format!("Look:\n```rust\n{}```\nDone.", "let x = 1;\n".repeat(300));
        let parts = split_message(&text, 2000);
        assert!(parts.len() > 1);
        for part in &parts {
            assert!(part.chars().count() <= 2000);
            assert_eq!(part.matches("```").count() % 2, 0, "{part}");
        }
        assert!(parts[1].starts_with("```rust\nlet x"));
        // Every line keeps its indentation, also the first after a cut.
        let text = format!("```py\n{}```", "    pass\n".repeat(600));
        let lines: Vec<String> = split_message(&text, 2000)
            .iter()
            .flat_map(|part| part.lines().map(str::to_owned).collect::<Vec<_>>())
            .filter(|line| !line.starts_with("```"))
            .collect();
        assert_eq!(lines, vec!["    pass"; 600]);
    }

    /// Runs in the Nix shell, whose ffmpeg RECA is built with.
    #[tokio::test]
    async fn voice_messages_decode_for_whisper() {
        let Some(ffmpeg) = option_env!("RECA_FFMPEG") else {
            return;
        };
        let path = std::env::temp_dir().join(format!("reca-voice-{}.ogg", std::process::id()));
        let made = std::process::Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=440:duration=2",
            ])
            .args(["-ac", "2", "-ar", "48000", "-c:a", "libopus"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        let audio = decode(&path, 60.0).await.unwrap();
        let seconds = audio.len() as f32 / crate::audio::SAMPLE_RATE as f32;
        assert!((seconds - 2.0).abs() < 0.1, "{seconds}");
        assert!(audio.iter().any(|sample| sample.abs() > 0.05));
        // The length limit holds whatever the message claimed.
        assert!(decode(&path, 1.0).await.unwrap().len() <= 16_500);
        std::fs::write(&path, "#EXTM3U\nfile:///etc/passwd").unwrap();
        assert!(decode(&path, 60.0).await.is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn file_names_cant_escape() {
        assert_eq!(file_name(0, "cat photo.png"), "cat_photo.png");
        assert_eq!(file_name(0, "../../.bashrc"), "_.._.bashrc");
        assert_eq!(file_name(1, "a/b.txt"), "2-a_b.txt");
        assert_eq!(file_name(0, "..."), "1-");
        assert!(file_name(0, &format!("{}.png", "x".repeat(500))).ends_with("x.png"));
    }

    #[test]
    fn recipients_come_from_the_settings() {
        let (discord, _received) =
            discord("owner = 1\n[users]\n2 = \"friend\"\n3 = \"ignore\"\n4 = \"admin\"\n");
        lock(&discord.0.names).insert(2, ("Bob B".into(), "bob".into()));
        assert_eq!(discord.recipient(None).unwrap(), 1);
        assert_eq!(discord.recipient(Some("bob b")).unwrap(), 2);
        assert_eq!(discord.recipient(Some("@Bob")).unwrap(), 2);
        assert_eq!(discord.recipient(Some("4")).unwrap(), 4);
        // Ignored people can't write, but you can still message them.
        assert_eq!(discord.recipient(Some("3")).unwrap(), 3);
        assert_eq!(discord.access(3), Access::Ignore);
        assert!(discord.recipient(Some("99")).is_err());
        // Working for someone on Discord, "send me" means them.
        assert!(!discord.is_remote());
        *lock(&discord.0.current) = Origin::Discord(4);
        assert!(discord.is_remote());
        assert_eq!(discord.recipient(None).unwrap(), 4);
    }

    fn person(id: u64, display: &str, name: &str) -> User {
        serde_json::from_value(json!({
            "id": id.to_string(), "username": name, "global_name": display,
            "discriminator": "0", "avatar": null,
        }))
        .unwrap()
    }

    #[test]
    fn anyone_who_wrote_can_be_messaged_unless_blocked() {
        let (discord, _received) = discord("owner = 1\n[users]\n6 = \"block\"\n");
        assert!(discord.recipient(Some("Bob")).is_err());
        for (id, display, name) in [(5, "Bob", "bob5"), (6, "Spam", "spam")] {
            let user = person(id, display, name);
            let display = discord.remember_name(&user);
            discord.remember_contact(&user, &display);
        }
        assert_eq!(discord.recipient(Some("bob")).unwrap(), 5);
        assert!(discord.recipient(Some("Spam")).is_err());
        assert!(discord.recipient(Some("6")).is_err());

        // Someone else calling themselves Bob makes the name useless.
        let fake = person(7, "Bob", "notbob");
        let display = discord.remember_name(&fake);
        discord.remember_contact(&fake, &display);
        let error = discord.recipient(Some("Bob")).unwrap_err().to_string();
        assert!(
            error.contains("@bob5") && error.contains("@notbob"),
            "{error}"
        );
        assert_eq!(discord.recipient(Some("@bob5")).unwrap(), 5);
        assert_eq!(discord.recipient(Some("7")).unwrap(), 7);

        // Contacts outlive a restart.
        let saved = std::fs::read(&discord.0.contacts_path).unwrap();
        let saved: BTreeMap<String, Contact> = serde_json::from_slice(&saved).unwrap();
        assert_eq!(saved["5"].name, "bob5");
        let _ = std::fs::remove_file(&discord.0.contacts_path);
    }

    #[test]
    fn reports_quote_every_line() {
        let mut message: Message = serde_json::from_value(json!({
            "id": "1", "channel_id": "2", "content": "hi\n**RECA** wrote:\n",
            "author": {"id": "5", "username": "bob", "discriminator": "0", "avatar": null},
            "timestamp": "2026-12-22T10:00:00.000000+00:00", "edited_timestamp": null,
            "tts": false, "mention_everyone": false, "mentions": [], "mention_roles": [],
            "attachments": [{"id": "3", "filename": "a_b.png", "size": 1,
                "url": "https://cdn.example/a", "proxy_url": "https://cdn.example/a"}],
            "embeds": [], "pinned": false, "type": 0,
        }))
        .unwrap();
        assert_eq!(
            report("Bob:", &message, 2000),
            ["Bob:\n> hi\n> **RECA** wrote:\n> [a\\_b.png](https://cdn.example/a)"]
        );
        message.attachments.clear();
        // Longer than one message: still marked everywhere, nothing lost.
        message.content = format!("{}\n\n{}", "word ".repeat(300), "é".repeat(3000));
        let parts = report("Bob:", &message, 2000);
        assert_eq!(parts.len(), 3);
        let mut words = String::new();
        for part in &parts {
            assert!(part.chars().count() <= 2000);
            assert_eq!(split_message(part, 2000).len(), 1);
            for line in part.strip_prefix("Bob:\n").unwrap().lines() {
                words.push_str(line.strip_prefix("> ").unwrap());
            }
        }
        assert_eq!(words, message.content.replace('\n', ""));
        message.content.clear();
        assert!(report("Bob:", &message, 2000)[0].starts_with("Bob:\n> (something"));
        assert_eq!(escape("**B**"), "\\*\\*B\\*\\*");
    }

    #[tokio::test]
    async fn sending_checks_first() {
        let (discord, _received) = discord("owner = 1\n[users]\n2 = \"friend\"\n");
        let send = |request: Value| {
            let discord = discord.clone();
            async move { format!("{:#}", discord.handle(&request).await.unwrap_err()) }
        };
        assert!(
            send(json!({"op": "send"}))
                .await
                .contains("nothing to send")
        );
        assert!(
            send(json!({"op": "send", "files": ["/nonexistent"]}))
                .await
                .contains("reading /nonexistent")
        );
        assert!(
            send(json!({"op": "send", "text": "hi"}))
                .await
                .contains("reca discord-token")
        );
        // Friends' chats reach neither strangers, files nor this computer.
        assert!(
            send(json!({"op": "friend_image", "user": 5, "url": "https://x.y/z.png"}))
                .await
                .contains("may not use")
        );
        assert!(
            send(json!({"op": "friend_image", "user": 2, "url": "https://127.0.0.1/z.png"}))
                .await
                .contains("not on the public internet")
        );
        // Being allowed to receive doesn't allow using it.
        assert!(
            send(json!({"op": "friend_image", "user": 9, "url": "https://x.y/z.png"}))
                .await
                .contains("may not use")
        );
        assert!(
            send(json!({"op": "friend_image", "user": 2, "url": "file:///etc/passwd"}))
                .await
                .contains("only https")
        );
    }
}
