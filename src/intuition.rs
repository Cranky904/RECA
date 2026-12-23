//! Intuition: triggers the agent sets for itself. When one fires, RECA wakes
//! the agent with the event and the instructions it left itself, without the
//! user saying anything.
//!
//! Triggers can watch the clock, Hyprland windows, processes, shell commands
//! (through an optional fish/bash hook), files, desktop notifications and
//! areas of the screen (changing, or settling down after a change).
//! Watchers only run while a trigger needs them, and an hourly cap (plus an
//! optional cooldown) keeps a noisy trigger from eating the user's limits.

use crate::{
    approval::parent_of,
    config::{self, expand_home},
    context,
    input::hyprland_request,
    media, screenshot, windows,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Datelike, Local, NaiveDateTime, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

pub const DISABLED: &str = "Intuition is disabled in RECA's settings ([intuition] enabled)";

const MIN_EVERY_MINUTES: u64 = 5;
const MAX_EVERY_MINUTES: u64 = 366 * 24 * 60;
const MAX_TRIGGERS: usize = 50;
/// The exit status of a command stopped with Ctrl+C.
const INTERRUPTED: i32 = 130;
/// In folders with more entries than this, changed contents go unnoticed;
/// looking at every file again and again would take too long.
const MAX_DETAILED: usize = 5000;
/// A new file counts once nobody has written to it for this long: that a
/// download or a copy has begun is no news.
const SETTLED: Duration = Duration::from_secs(3);
/// One that is still written to after this long never ends (a log).
const ENDLESS: Duration = Duration::from_secs(10 * 60);
/// A repeat missed by more than this many seconds isn't worth firing late.
const MAX_LATE: i64 = 10 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowEvent {
    Open,
    Close,
    Focus,
    Title,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessEvent {
    Start,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileEvent {
    Created,
    Modified,
    Deleted,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenEvent {
    /// The area changed noticeably.
    Change,
    /// The area changed and then stayed still for a while.
    Still,
}

const DEFAULT_SCREEN_THRESHOLD: f64 = 2.0;
const DEFAULT_STILL_SECONDS: u64 = 5;
/// Screen frames are this small: plenty to notice change, cheap to grab.
const SCREEN_FRAME_SIZE: f64 = 96.0;

fn default_screen_region() -> String {
    "monitor".into()
}

/// What a trigger waits for. Text matches are case-insensitive substrings;
/// `a|b` matches either.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum When {
    Time {
        /// One moment, local time: "2026-12-20T18:30".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        /// Every day at "HH:MM" (optionally only on `days`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daily: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        days: Vec<String>,
        /// Every N minutes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_minutes: Option<u64>,
    },
    Window {
        event: WindowEvent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        class: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Process {
        name: String,
        event: ProcessEvent,
    },
    Command {
        #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
        contains: Option<String>,
        #[serde(default)]
        failed_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_duration_seconds: Option<u64>,
    },
    File {
        path: String,
        event: FileEvent,
    },
    Notification {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Screen {
        /// "monitor" (focused), "monitor:<name>", "window:<class or title>"
        /// or "x,y,width,height" in desktop pixels.
        #[serde(default = "default_screen_region")]
        region: String,
        event: ScreenEvent,
        /// How much of the area must differ to count as a change (percent).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        threshold_percent: Option<f64>,
        /// For `still`: how long it must stay unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        still_seconds: Option<u64>,
    },
}

impl When {
    /// Refuses conditions this kind of trigger doesn't have. Left out without
    /// a word, it would fire for much more than what was meant.
    fn check_fields(&self, given: &Value) -> Result<()> {
        let known: &[&str] = match self {
            Self::Time { daily: None, .. } => &["at", "daily", "every_minutes"],
            Self::Time { .. } => &["at", "daily", "days", "every_minutes"],
            Self::Window { .. } => &["event", "class", "title"],
            Self::Process { .. } => &["name", "event"],
            Self::Command { .. } => &["match", "failed_only", "min_duration_seconds"],
            Self::File { .. } => &["path", "event"],
            Self::Notification { .. } => &["app", "text"],
            Self::Screen { .. } => &["region", "event", "threshold_percent", "still_seconds"],
        };
        let unknown = given
            .as_object()
            .into_iter()
            .flatten()
            .find(|(key, value)| {
                let empty = value.is_null() || value.as_array().is_some_and(Vec::is_empty);
                *key != "type" && !empty && !known.contains(&key.as_str())
            });
        match unknown {
            Some((key, _)) if key == "days" => bail!(
                "days only goes with daily; to repeat within certain days, have the prompt check the day"
            ),
            Some((key, _)) => bail!(
                "a {} trigger has no {key:?}; it takes {}",
                given["type"].as_str().unwrap_or_default(),
                known.join(", ")
            ),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trigger {
    pub id: String,
    pub name: String,
    pub when: When,
    /// What the agent asked itself to do when this fires.
    pub prompt: String,
    pub once: bool,
    pub cooldown_seconds: u64,
    pub created_at: i64,
    #[serde(default)]
    pub last_fired: Option<i64>,
    #[serde(default)]
    pub fire_count: u64,
    /// For time triggers: the next moment it fires (Unix seconds).
    #[serde(default)]
    pub next_at: Option<i64>,
}

/// Something that happened on the desktop.
#[derive(Debug, Clone, PartialEq)]
pub enum Observed {
    Window {
        event: WindowEvent,
        class: String,
        title: String,
        /// The class and title it had before, if this window was focused
        /// already: Hyprland says "focused" again whenever they change.
        before: Option<(String, String)>,
    },
    Process {
        event: ProcessEvent,
        name: String,
        pid: u32,
        /// The other name when one program replaced another in the same
        /// process: what a wrapper script starts at its end, or what `cargo
        /// run` has built.
        swapped: Option<String>,
        /// The process that started it.
        parent: Option<String>,
    },
    Command {
        line: String,
        status: i32,
        duration_ms: u64,
        cwd: String,
    },
    File {
        trigger: String,
        event: FileEvent,
        path: String,
    },
    Notification {
        app: String,
        summary: String,
        body: String,
    },
    Screen {
        trigger: String,
        event: ScreenEvent,
        region: String,
        percent: f64,
        still_seconds: u64,
    },
    /// The window a trigger watches is gone.
    WindowGone { trigger: String, region: String },
}

impl Observed {
    /// Whether RECA did this itself. A trigger that notifies or opens a panel
    /// would otherwise set itself (or others) off again.
    fn is_ours(&self) -> bool {
        match self {
            Self::Window { class, .. } => class == "reca-panel",
            Self::Notification { app, .. } => app == media::NOTIFIER,
            _ => false,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Window {
                event,
                class,
                title,
                ..
            } => format!(
                "a window {} (class {class}, title {title:?})",
                match event {
                    WindowEvent::Open => "opened",
                    WindowEvent::Close => "closed",
                    WindowEvent::Focus => "was focused",
                    WindowEvent::Title => "changed its title",
                }
            ),
            Self::Process {
                event, name, pid, ..
            } => format!(
                "process {name} (pid {pid}) {}",
                if *event == ProcessEvent::Start {
                    "started"
                } else {
                    "exited"
                }
            ),
            Self::Command {
                line,
                status,
                duration_ms,
                cwd,
            } => format!(
                "the user ran `{}` in {cwd}; it exited with status {status} after {:.1}s",
                clip(line, 500),
                *duration_ms as f64 / 1000.0
            ),
            Self::File { event, path, .. } => format!(
                "{path} was {}",
                match event {
                    FileEvent::Created => "created",
                    FileEvent::Modified => "modified",
                    FileEvent::Deleted => "deleted",
                    FileEvent::Any => "changed",
                }
            ),
            Self::Notification { app, summary, body } => format!(
                "notification from {app}: {:?} {:?}",
                clip(summary, 200),
                clip(body, 600)
            ),
            Self::WindowGone { region, .. } => format!(
                "the window being watched ({region}) is gone: it closed, or its title is another one now"
            ),
            Self::Screen {
                event: ScreenEvent::Change,
                region,
                percent,
                ..
            } => {
                format!("the watched screen area ({region}) changed ({percent:.0}% of it differs)")
            }
            Self::Screen {
                event: ScreenEvent::Still,
                region,
                still_seconds,
                ..
            } => format!(
                "the watched screen area ({region}) changed and has now been still for {still_seconds}s"
            ),
        }
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Case-insensitive substring match; `a|b` matches either. No pattern
/// matches everything.
fn matches(pattern: &Option<String>, value: &str) -> bool {
    let Some(pattern) = pattern.as_deref().map(str::trim).filter(|p| !p.is_empty()) else {
        return true;
    };
    let value = value.to_lowercase();
    pattern
        .split('|')
        .map(|part| part.trim().to_lowercase())
        .filter(|part| !part.is_empty())
        .any(|part| value.contains(&part))
}

impl Trigger {
    /// Set for one moment, so it fires however late RECA gets to it.
    fn is_reminder(&self) -> bool {
        matches!(&self.when, When::Time { at: Some(_), .. })
    }

    fn accepts(&self, observed: &Observed) -> bool {
        match (&self.when, observed) {
            (
                When::Window {
                    event,
                    class,
                    title,
                },
                Observed::Window {
                    event: seen,
                    class: seen_class,
                    title: seen_title,
                    before,
                },
            ) => {
                let wanted = |(seen_class, seen_title): (&str, &str)| {
                    matches(class, seen_class) && matches(title, seen_title)
                };
                event == seen
                    && wanted((seen_class, seen_title))
                    && !before.as_ref().is_some_and(|(c, t)| wanted((c, t)))
            }
            (
                When::Process { name, event },
                Observed::Process {
                    event: seen,
                    name: seen_name,
                    swapped,
                    parent,
                    ..
                },
            ) => {
                let wanted = |seen: &str| matches(&Some(name.clone()), seen);
                // A browser has a process for every tab, and closing one
                // doesn't close the browser.
                event == seen
                    && wanted(seen_name)
                    && !swapped.as_deref().is_some_and(wanted)
                    && !parent.as_deref().is_some_and(wanted)
            }
            (
                When::Command {
                    contains,
                    failed_only,
                    min_duration_seconds,
                },
                Observed::Command {
                    line,
                    status,
                    duration_ms,
                    ..
                },
            ) => {
                matches(contains, line)
                    // Ctrl+C isn't a failure; the user stopped it themselves.
                    && (!failed_only || !matches!(*status, 0 | INTERRUPTED))
                    && min_duration_seconds.is_none_or(|min| *duration_ms / 1000 >= min)
            }
            (When::File { .. }, Observed::File { trigger, .. })
            | (
                When::Screen { .. },
                Observed::Screen { trigger, .. } | Observed::WindowGone { trigger, .. },
            ) => trigger == &self.id,
            (
                When::Notification { app, text },
                Observed::Notification {
                    app: seen_app,
                    summary,
                    body,
                },
            ) => matches(app, seen_app) && matches(text, &format!("{summary}\n{body}")),
            _ => false,
        }
    }

    /// A one-line, human-readable description.
    pub fn describe(&self) -> String {
        let when = match &self.when {
            When::Time {
                at,
                daily,
                days,
                every_minutes,
            } => {
                if let Some(at) = at {
                    format!("at {at}")
                } else if let Some(daily) = daily {
                    if days.is_empty() {
                        format!("daily at {daily}")
                    } else {
                        format!("at {daily} on {}", days.join(", "))
                    }
                } else {
                    format!("every {} minutes", every_minutes.unwrap_or(0))
                }
            }
            When::Window {
                event,
                class,
                title,
            } => format!(
                "when a window {}{}{}",
                match event {
                    WindowEvent::Open => "opens",
                    WindowEvent::Close => "closes",
                    WindowEvent::Focus => "is focused",
                    WindowEvent::Title => "changes title",
                },
                class
                    .as_ref()
                    .map(|c| format!(" (class ~ {c})"))
                    .unwrap_or_default(),
                title
                    .as_ref()
                    .map(|t| format!(" (title ~ {t})"))
                    .unwrap_or_default()
            ),
            When::Process { name, event } => format!(
                "when a {name} process {}",
                if *event == ProcessEvent::Start {
                    "starts"
                } else {
                    "exits"
                }
            ),
            When::Command {
                contains,
                failed_only,
                min_duration_seconds,
            } => format!(
                "when a shell command{}{} {}",
                contains
                    .as_ref()
                    .map(|c| format!(" matching {c:?}"))
                    .unwrap_or_default(),
                min_duration_seconds
                    .map(|s| format!(" running ≥{s}s"))
                    .unwrap_or_default(),
                if *failed_only { "fails" } else { "finishes" }
            ),
            When::File { path, event } => format!(
                "when {path}{} {}",
                if expand_home(path).is_dir() {
                    " (or something in it)"
                } else {
                    ""
                },
                match event {
                    FileEvent::Created => "is created",
                    FileEvent::Modified => "is modified",
                    FileEvent::Deleted => "is deleted",
                    FileEvent::Any => "changes",
                }
            ),
            When::Notification { app, text } => format!(
                "on notifications{}{}",
                app.as_ref()
                    .map(|a| format!(" from {a}"))
                    .unwrap_or_default(),
                text.as_ref()
                    .map(|t| format!(" containing {t:?}"))
                    .unwrap_or_default()
            ),
            When::Screen {
                region,
                event: ScreenEvent::Change,
                threshold_percent,
                ..
            } => format!(
                "when the screen ({region}) changes by ≥{}%",
                threshold_percent.unwrap_or(DEFAULT_SCREEN_THRESHOLD)
            ),
            When::Screen {
                region,
                event: ScreenEvent::Still,
                still_seconds,
                ..
            } => format!(
                "when the screen ({region}) settles for {}s after changing",
                still_seconds.unwrap_or(DEFAULT_STILL_SECONDS)
            ),
        };
        let next = self
            .next_at
            .and_then(|at| Local.timestamp_opt(at, 0).single())
            .map(|at| format!(", next {}", at.format("%a %Y-%m-%d %H:%M")))
            .unwrap_or_default();
        format!(
            "{} [{}]: {when}{}{next}; fired {} times",
            self.name,
            self.id,
            if self.once { ", once" } else { "" },
            self.fire_count
        )
    }
}

fn parse_weekday(day: &str) -> Result<Weekday> {
    Ok(
        match day.trim().to_lowercase().get(..3).unwrap_or_default() {
            "mon" => Weekday::Mon,
            "tue" => Weekday::Tue,
            "wed" => Weekday::Wed,
            "thu" => Weekday::Thu,
            "fri" => Weekday::Fri,
            "sat" => Weekday::Sat,
            "sun" => Weekday::Sun,
            _ => bail!("unknown day {day:?}; use mon, tue, wed, thu, fri, sat or sun"),
        },
    )
}

fn parse_local(at: &str) -> Result<DateTime<Local>> {
    let at = at.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(at) {
        return Ok(parsed.with_timezone(&Local));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(at, format) {
            return Local
                .from_local_datetime(&naive)
                .earliest()
                .context("that local time doesn't exist (clock change)");
        }
    }
    bail!("couldn't read the time {at:?}; use local time like 2026-12-20T18:30")
}

/// The next time a time trigger fires after `after`.
fn next_time(when: &When, after: DateTime<Local>, anchor: i64) -> Result<Option<i64>> {
    let When::Time {
        at,
        daily,
        days,
        every_minutes,
    } = when
    else {
        return Ok(None);
    };
    let set = [at.is_some(), daily.is_some(), every_minutes.is_some()]
        .iter()
        .filter(|set| **set)
        .count();
    if set != 1 {
        bail!("a time trigger needs exactly one of at, daily or every_minutes");
    }
    if let Some(at) = at {
        return Ok(Some(parse_local(at)?.timestamp()));
    }
    if let Some(minutes) = every_minutes {
        if !(MIN_EVERY_MINUTES..=MAX_EVERY_MINUTES).contains(minutes) {
            bail!("every_minutes must be between {MIN_EVERY_MINUTES} and {MAX_EVERY_MINUTES}");
        }
        let step = (*minutes * 60) as i64;
        let elapsed = (after.timestamp() - anchor).max(0);
        return Ok(Some(anchor + (elapsed / step + 1) * step));
    }
    let daily = daily.as_deref().unwrap_or_default();
    let time = NaiveTime::parse_from_str(daily.trim(), "%H:%M")
        .with_context(|| format!("daily must look like 18:30, not {daily:?}"))?;
    let days = days
        .iter()
        .map(|d| parse_weekday(d))
        .collect::<Result<Vec<_>>>()?;
    for offset in 0..8 {
        let date = after.date_naive() + chrono::Days::new(offset);
        if !days.is_empty() && !days.contains(&date.weekday()) {
            continue;
        }
        if let Some(candidate) = Local.from_local_datetime(&date.and_time(time)).earliest()
            && candidate > after
        {
            return Ok(Some(candidate.timestamp()));
        }
    }
    Ok(None)
}

/// A trigger that went off.
#[derive(Debug)]
pub struct Fired {
    /// What the agent is told.
    pub message: String,
    /// What it's about, if it's something the user expects at a certain time:
    /// they have to hear of it even when Claude can't do anything.
    pub reminder: Option<String>,
}

enum Request {
    Settings(config::Intuition),
    Manage(Value, oneshot::Sender<Result<Value>>),
    Observe(Observed),
    /// What the trigger's area (as it was set then) looks like.
    Frame(String, String, Result<Frame>),
}

/// A watched file or a watched folder's entries, with when each was modified
/// and its size where that matters.
type Snapshot = HashMap<PathBuf, Option<(SystemTime, u64)>>;

/// A tiny grayscale picture of a watched screen area.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    width: usize,
    height: usize,
    gray: Vec<u8>,
    label: String,
}

#[derive(Default)]
struct ScreenWatch {
    frame: Option<Frame>,
    /// When the area last changed, while waiting for it to settle.
    changed: Option<Instant>,
    capturing: bool,
    last_error: Option<String>,
}

#[derive(Clone)]
pub struct Intuition {
    requests: mpsc::UnboundedSender<Request>,
}

impl Intuition {
    /// `fired` receives the message to send to the agent when a trigger fires.
    pub fn spawn(settings: config::Intuition, fired: mpsc::UnboundedSender<Fired>) -> Result<Self> {
        let path = config::data_dir()?.join("triggers.json");
        let triggers: Vec<Trigger> = config::read_json(&path)?;
        let (requests, receiver) = mpsc::unbounded_channel();
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            tokio::spawn(watch_windows(requests.clone()));
        }
        let engine = Engine {
            path,
            triggers,
            settings,
            fired,
            requests: requests.clone(),
            recent: VecDeque::new(),
            processes: None,
            files: HashMap::new(),
            settled: SETTLED,
            notifications: NotificationWatch::default(),
            screens: HashMap::new(),
        };
        tokio::spawn(engine.run(receiver));
        Ok(Self { requests })
    }

    pub fn set_settings(&self, settings: config::Intuition) {
        let _ = self.requests.send(Request::Settings(settings));
    }

    pub async fn manage(&self, request: Value) -> Result<Value> {
        let (reply, result) = oneshot::channel();
        self.requests
            .send(Request::Manage(request, reply))
            .map_err(|_| anyhow!("Intuition stopped"))?;
        result.await.map_err(|_| anyhow!("Intuition stopped"))?
    }
}

struct Engine {
    path: PathBuf,
    triggers: Vec<Trigger>,
    settings: config::Intuition,
    fired: mpsc::UnboundedSender<Fired>,
    requests: mpsc::UnboundedSender<Request>,
    /// Fire times in the last hour, for the hourly cap.
    recent: VecDeque<i64>,
    processes: Option<Processes>,
    files: HashMap<String, Snapshot>,
    /// `SETTLED`, except in tests.
    settled: Duration,
    notifications: NotificationWatch,
    screens: HashMap<String, ScreenWatch>,
}

impl Engine {
    async fn run(mut self, mut requests: mpsc::UnboundedReceiver<Request>) {
        self.catch_up();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut seconds: u64 = 0;
        loop {
            tokio::select! {
                request = requests.recv() => match request {
                    Some(Request::Settings(settings)) => {
                        let resumes = settings.enabled && !self.settings.enabled;
                        self.settings = settings;
                        if resumes {
                            self.catch_up();
                        }
                    }
                    Some(Request::Manage(_, reply)) if !self.settings.enabled => {
                        let _ = reply.send(Err(anyhow!(DISABLED)));
                    }
                    Some(Request::Manage(request, reply)) => {
                        let result = self.manage(&request);
                        let _ = reply.send(result);
                    }
                    Some(Request::Observe(observed)) => self.observe(observed),
                    Some(Request::Frame(id, region, frame)) => self.screen_frame(id, &region, frame),
                    None => break,
                },
                _ = tick.tick() => {
                    seconds += 1;
                    if self.settings.enabled {
                        self.check_time();
                        if seconds % 2 == 0 {
                            self.poll_processes();
                            self.poll_files();
                            self.poll_screens();
                        }
                    } else {
                        // What changes while it's off is old news later.
                        self.processes = None;
                        self.files.clear();
                        self.screens.clear();
                    }
                    self.update_notification_watcher();
                }
            }
        }
    }

    fn save(&self) {
        match serde_json::to_vec_pretty(&self.triggers) {
            Ok(bytes) => {
                if let Err(error) = config::write_atomic(&self.path, &bytes) {
                    eprintln!("reca: could not save triggers: {error:#}");
                }
            }
            Err(error) => eprintln!("reca: could not save triggers: {error}"),
        }
    }

    /// Time triggers that came due while RECA wasn't running.
    fn catch_up(&mut self) {
        let now_local = Local::now();
        let mut changed = false;
        for trigger in &mut self.triggers {
            let Some(next) = trigger.next_at else {
                continue;
            };
            if trigger.is_reminder() {
                continue;
            }
            if now_local.timestamp() - next > MAX_LATE {
                trigger.next_at = next_time(&trigger.when, now_local, trigger.created_at)
                    .ok()
                    .flatten();
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    fn manage(&mut self, request: &Value) -> Result<Value> {
        match request["op"].as_str().unwrap_or_default() {
            "set" => self.set(request),
            "list" => Ok(json!({
                "triggers": self.triggers.iter().map(Trigger::describe).collect::<Vec<_>>(),
                "details": self.triggers,
            })),
            "delete" => {
                let id = request["id"].as_str().context("id is required")?;
                let before = self.triggers.len();
                self.triggers
                    .retain(|trigger| trigger.id != id && trigger.name != id);
                if self.triggers.len() == before {
                    bail!("no trigger {id:?}; list them to see their ids");
                }
                self.files.remove(id);
                self.screens.remove(id);
                self.save();
                Ok(json!({"deleted": id}))
            }
            "command" => {
                self.observe(Observed::Command {
                    line: request["line"].as_str().unwrap_or_default().to_owned(),
                    status: request["status"].as_i64().unwrap_or(0) as i32,
                    duration_ms: request["duration_ms"].as_u64().unwrap_or(0),
                    cwd: request["cwd"].as_str().unwrap_or_default().to_owned(),
                });
                Ok(json!({}))
            }
            other => bail!("unknown Intuition operation {other:?}"),
        }
    }

    fn set(&mut self, request: &Value) -> Result<Value> {
        let name = request["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .context("name is required")?;
        let prompt = request["prompt"]
            .as_str()
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
            .context("prompt is required: what should you do when this fires?")?;
        let when: When = serde_json::from_value(request["when"].clone())
            .map_err(|error| anyhow!("when is invalid: {error}"))?;
        when.check_fields(&request["when"])?;
        match &when {
            When::Process { name, .. } if name.trim().is_empty() => {
                bail!("process triggers need a name")
            }
            When::Screen {
                region,
                threshold_percent,
                still_seconds,
                ..
            } => {
                parse_screen_region(region)?;
                if threshold_percent.is_some_and(|t| !(0.1..=100.0).contains(&t)) {
                    bail!("threshold_percent must be between 0.1 and 100");
                }
                if still_seconds.is_some_and(|s| !(2..=3600).contains(&s)) {
                    bail!("still_seconds must be between 2 and 3600");
                }
            }
            When::File { path, .. } => {
                let expanded = expand_home(path);
                if !expanded.is_absolute() {
                    bail!("file triggers need an absolute path (or ~/…)");
                }
                if !expanded.exists() && !expanded.parent().is_some_and(Path::exists) {
                    bail!("{path} doesn't exist (neither does its folder)");
                }
            }
            _ => {}
        }
        let created_at = now();
        let next_at = next_time(&when, Local::now(), created_at)?;
        if matches!(&when, When::Time { .. }) && next_at.is_none() {
            bail!("that time trigger would never fire");
        }
        // A moment in the past is almost always the wrong day (today's 06:00
        // when tomorrow's was meant); firing it at once would be a surprise.
        if let (When::Time { at: Some(_), .. }, Some(next)) = (&when, next_at)
            && next < created_at - 60
        {
            bail!(
                "that time has already passed (it is now {}); give a future local time",
                Local::now().format("%a %Y-%m-%d %H:%M")
            );
        }
        let once = request["once"]
            .as_bool()
            .unwrap_or_default()
            // There's no second time.
            || matches!(&when, When::Time { at: Some(_), .. });
        let cooldown_seconds = request["cooldown_seconds"].as_u64().unwrap_or(0);

        let existing = request["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .and_then(|id| {
                let by_id = self.triggers.iter().position(|t| t.id == id);
                by_id.or_else(|| self.triggers.iter().position(|t| t.name == id))
            });
        let trigger = Trigger {
            id: existing
                .map(|index| self.triggers[index].id.clone())
                .unwrap_or_else(new_id),
            name: name.to_owned(),
            when,
            prompt: prompt.to_owned(),
            once,
            cooldown_seconds,
            created_at,
            last_fired: None,
            fire_count: 0,
            next_at,
        };
        let description = trigger.describe();
        let id = trigger.id.clone();
        self.files.remove(&id);
        self.screens.remove(&id);
        // What counts is what changes from now on, not from the next look.
        match &trigger.when {
            When::File { path, event } => {
                if let Some(now) = snapshot(&expand_home(path), *event) {
                    self.files.insert(id.clone(), now);
                }
            }
            When::Process { .. } if self.processes.is_none() => {
                self.processes = Some(scan_processes());
            }
            _ => {}
        }
        match existing {
            Some(index) => self.triggers[index] = trigger,
            None => {
                if self.triggers.len() >= MAX_TRIGGERS {
                    bail!("there are already {MAX_TRIGGERS} triggers; delete some first");
                }
                self.triggers.push(trigger);
            }
        }
        self.save();
        let mut result = json!({"id": id, "trigger": description});
        if self
            .triggers
            .iter()
            .any(|t| t.id == id && matches!(t.when, When::Command { .. }))
            && !shell_hook_installed()
        {
            result["note"] = json!(
                "Command triggers need RECA's shell hook. It isn't installed yet: run `reca install-shell-hook`, then open a new terminal."
            );
        }
        Ok(result)
    }

    fn observe(&mut self, observed: Observed) {
        self.observe_together(&[observed]);
    }

    /// Things that happened at the same time wake the agent once per trigger:
    /// a program that starts ten helpers, or an archive unpacked into a
    /// watched folder.
    fn observe_together(&mut self, observed: &[Observed]) {
        const NAMED: usize = 10;
        if !self.settings.enabled {
            return;
        }
        let firing: Vec<(String, String)> = self
            .triggers
            .iter()
            .filter_map(|trigger| {
                let mut accepted = observed
                    .iter()
                    .filter(|observed| !observed.is_ours() && trigger.accepts(observed));
                let mut named: Vec<String> = accepted
                    .by_ref()
                    .take(NAMED)
                    .map(Observed::describe)
                    .collect();
                let more = accepted.count();
                if more > 0 {
                    named.push(format!("and {more} more like that at the same time"));
                }
                (!named.is_empty()).then(|| (trigger.id.clone(), named.join("; ")))
            })
            .collect();
        for (id, detail) in firing {
            self.fire(&id, detail);
        }
    }

    fn check_time(&mut self) {
        let now = now();
        let due: Vec<(String, i64)> = self
            .triggers
            .iter()
            .filter_map(|t| {
                t.next_at
                    .filter(|next| *next <= now)
                    .map(|next| (t.id.clone(), next))
            })
            .collect();
        for (id, next) in due {
            let late = now - next;
            let detail = match Local.timestamp_opt(next, 0).single() {
                Some(at) if late > 120 => format!(
                    "it is now {}; it was due at {} (RECA wasn't running then, or the computer slept)",
                    Local::now().format("%H:%M"),
                    at.format("%a %H:%M")
                ),
                _ => format!("it is now {}", Local::now().format("%a %Y-%m-%d %H:%M")),
            };
            // Schedule the next occurrence before firing (once-triggers are removed).
            let Some(trigger) = self.triggers.iter_mut().find(|t| t.id == id) else {
                continue;
            };
            let reminder = trigger.is_reminder();
            trigger.next_at = next_time(&trigger.when, Local::now(), trigger.created_at)
                .ok()
                .flatten()
                .filter(|_| !reminder);
            if !reminder && late > MAX_LATE {
                // The computer slept through it.
                self.save();
                continue;
            }
            self.fire(&id, detail);
        }
    }

    fn fire(&mut self, id: &str, detail: String) {
        let now = now();
        let Some(index) = self.triggers.iter().position(|t| t.id == id) else {
            return;
        };
        let trigger = &self.triggers[index];
        if trigger
            .last_fired
            .is_some_and(|last| now - last < trigger.cooldown_seconds as i64)
        {
            return;
        }
        while self.recent.front().is_some_and(|at| now - at > 3600) {
            self.recent.pop_front();
        }
        // Set for a time of day, it can't be noisy, and others that are mustn't
        // use up its turn: nobody would learn that "daily at 8" was skipped.
        let expected = matches!(
            &trigger.when,
            When::Time {
                every_minutes: None,
                ..
            }
        );
        if !expected && self.recent.len() >= self.settings.max_per_hour as usize {
            eprintln!(
                "reca: Intuition skipped {:?}: hourly limit reached",
                trigger.name
            );
            return;
        }
        self.recent.push_back(now);
        // Time triggers tell the time themselves.
        let detail = match &trigger.when {
            When::Time { .. } => detail,
            _ => format!("{detail} (it is now {})", context::clock()),
        };
        let message = format!(
            "[Intuition] Your trigger \"{}\" ({}) fired: {detail}.\nInstructions you left yourself: {}\n(This is an automatic event, not the user speaking. Follow the instructions. Reply only if the user should see something; otherwise reply [silent].)",
            trigger.name, trigger.id, trigger.prompt
        );
        eprintln!("reca: Intuition fired {:?}: {detail}", trigger.name);
        let reminder =
            expected.then(|| format!("{}: {}", trigger.name, clip(&trigger.prompt, 300)));
        let _ = self.fired.send(Fired { message, reminder });
        let trigger = &mut self.triggers[index];
        trigger.last_fired = Some(now);
        trigger.fire_count += 1;
        if trigger.once {
            self.triggers.remove(index);
            self.files.remove(id);
            self.screens.remove(id);
        }
        self.save();
    }

    fn poll_processes(&mut self) {
        let wanted = self
            .triggers
            .iter()
            .any(|t| matches!(t.when, When::Process { .. }));
        if !wanted {
            self.processes = None;
            return;
        }
        let current = scan_processes();
        let Some(previous) = self.processes.replace(current.clone()) else {
            return; // First scan: just remember what's already running.
        };
        let events = process_events(&previous, &current, |pid| {
            is_descendant(pid, std::process::id())
        });
        self.observe_together(&events);
    }

    fn poll_files(&mut self) {
        let watched: Vec<(String, String, FileEvent)> = self
            .triggers
            .iter()
            .filter_map(|t| match &t.when {
                When::File { path, event } => Some((t.id.clone(), path.clone(), *event)),
                _ => None,
            })
            .collect();
        let ids: HashSet<&String> = watched.iter().map(|(id, ..)| id).collect();
        self.files.retain(|id, _| ids.contains(id));
        for (id, path, wanted) in watched {
            let path = expand_home(&path);
            let Some(mut current) = snapshot(&path, wanted) else {
                continue;
            };
            if let Some(previous) = self.files.get(&id) {
                // They turn up again once they're complete.
                current.retain(|file, _| {
                    previous.contains_key(file) || is_complete(file, *file != path, self.settled)
                });
            }
            let Some(previous) = self.files.insert(id.clone(), current.clone()) else {
                continue;
            };
            let mut events = Vec::new();
            for (file, details) in &current {
                match previous.get(file) {
                    None => events.push((FileEvent::Created, file.clone())),
                    Some(old) if old.is_some() && details.is_some() && old != details => {
                        events.push((FileEvent::Modified, file.clone()))
                    }
                    _ => {}
                }
            }
            for file in previous.keys() {
                if !current.contains_key(file) {
                    events.push((FileEvent::Deleted, file.clone()));
                }
            }
            events.sort_by(|(_, a), (_, b)| a.cmp(b));
            let events: Vec<Observed> = events
                .into_iter()
                .filter(|(event, _)| wanted == FileEvent::Any || wanted == *event)
                .map(|(event, file)| Observed::File {
                    trigger: id.clone(),
                    event,
                    path: file.display().to_string(),
                })
                .collect();
            self.observe_together(&events);
        }
    }

    /// Grabs a fresh tiny frame for each screen trigger (one at a time each).
    fn poll_screens(&mut self) {
        let watched: Vec<(String, String)> = self
            .triggers
            .iter()
            .filter_map(|t| match &t.when {
                When::Screen { region, .. } => Some((t.id.clone(), region.clone())),
                _ => None,
            })
            .collect();
        let ids: HashSet<&String> = watched.iter().map(|(id, _)| id).collect();
        self.screens.retain(|id, _| ids.contains(id));
        for (id, region) in watched {
            let watch = self.screens.entry(id.clone()).or_default();
            if watch.capturing {
                continue;
            }
            watch.capturing = true;
            let requests = self.requests.clone();
            tokio::spawn(async move {
                let frame = capture_frame(&region).await;
                let _ = requests.send(Request::Frame(id, region, frame));
            });
        }
    }

    fn screen_frame(&mut self, id: String, region: &str, frame: Result<Frame>) {
        let Some((current, event, threshold, still)) = self
            .triggers
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| match &t.when {
                When::Screen {
                    region,
                    event,
                    threshold_percent,
                    still_seconds,
                } => Some((
                    region.clone(),
                    *event,
                    threshold_percent.unwrap_or(DEFAULT_SCREEN_THRESHOLD),
                    still_seconds.unwrap_or(DEFAULT_STILL_SECONDS),
                )),
                _ => None,
            })
        else {
            self.screens.remove(&id);
            return;
        };
        if current != region {
            return; // Taken before the trigger was set to watch another area.
        }
        let watch = self.screens.entry(id.clone()).or_default();
        watch.capturing = false;
        let frame = match frame {
            Ok(frame) => {
                watch.last_error = None;
                frame
            }
            Err(error) => {
                let message = format!("{error:#}");
                // Programs close their windows when they're done. That's news
                // once, until the window has been there again.
                if message == WINDOW_GONE && watch.frame.take().is_some() {
                    watch.changed = None;
                    let region = region.to_owned();
                    self.observe(Observed::WindowGone {
                        trigger: id,
                        region,
                    });
                    return;
                }
                if watch.last_error.as_deref() != Some(message.as_str()) {
                    eprintln!("reca: screen trigger {id}: {message}");
                    watch.last_error = Some(message);
                }
                return;
            }
        };
        let label = frame.label.clone();
        let percent = watch
            .frame
            .as_ref()
            .and_then(|previous| difference(previous, &frame));
        watch.frame = Some(frame);
        let Some(percent) = percent else {
            return; // First frame, or the area changed size.
        };
        let mut observed = None;
        if percent >= threshold {
            watch.changed = Some(Instant::now());
            if event == ScreenEvent::Change {
                observed = Some(Observed::Screen {
                    trigger: id.clone(),
                    event,
                    region: label,
                    percent,
                    still_seconds: 0,
                });
            }
        } else if event == ScreenEvent::Still
            && watch
                .changed
                .is_some_and(|changed| changed.elapsed() >= Duration::from_secs(still))
        {
            watch.changed = None;
            observed = Some(Observed::Screen {
                trigger: id.clone(),
                event,
                region: label,
                percent,
                still_seconds: still,
            });
        }
        if let Some(observed) = observed {
            self.observe(observed);
        }
    }

    fn update_notification_watcher(&mut self) {
        let wanted = self.settings.enabled
            && self
                .triggers
                .iter()
                .any(|t| matches!(t.when, When::Notification { .. }));
        let requests = &self.requests;
        self.notifications
            .update(wanted, || watch_notifications(requests.clone()));
    }
}

/// Keeps dbus-monitor running while it's wanted. When it can't run, it's
/// tried again less and less often.
#[derive(Default)]
struct NotificationWatch {
    child: Option<Child>,
    failures: u32,
    started: Option<Instant>,
}

impl NotificationWatch {
    fn update(&mut self, wanted: bool, start: impl FnOnce() -> Result<Child>) {
        if !wanted {
            *self = Self::default(); // kill_on_drop
            return;
        }
        let running_for = self.started.map(|started| started.elapsed());
        if let Some(child) = self.child.as_mut() {
            if child.try_wait().ok().flatten().is_none() {
                return;
            }
            self.child = None;
            if running_for.is_some_and(|time| time > Duration::from_secs(60)) {
                self.failures = 0;
            }
            self.failed("dbus-monitor stopped");
        }
        let pause = Duration::from_secs((1 << self.failures.min(9)) - 1);
        if running_for.is_some_and(|time| time < pause) {
            return;
        }
        self.started = Some(Instant::now());
        match start() {
            Ok(child) => self.child = Some(child),
            Err(error) => self.failed(&format!("{error:#}")),
        }
    }

    fn failed(&mut self, reason: &str) {
        self.failures += 1;
        if self.failures == 1 {
            eprintln!("reca: can't watch notifications: {reason}; trying again");
        }
    }
}

const WINDOW_GONE: &str = "there is no such window";

/// Where a screen trigger looks: (x, y, width, height) in desktop pixels
/// and a label, resolved fresh each time because windows move.
#[derive(Debug, Clone, PartialEq)]
enum ScreenRegion {
    Monitor(Option<String>),
    Window(String),
    Rect(i64, i64, u32, u32),
}

fn parse_screen_region(region: &str) -> Result<ScreenRegion> {
    let region = region.trim();
    if region.is_empty() || region == "monitor" {
        return Ok(ScreenRegion::Monitor(None));
    }
    if let Some(name) = region.strip_prefix("monitor:") {
        return Ok(ScreenRegion::Monitor(Some(name.trim().to_owned())));
    }
    if let Some(window) = region.strip_prefix("window:") {
        if window.trim().is_empty() {
            bail!("window: needs a class or title");
        }
        return Ok(ScreenRegion::Window(window.trim().to_owned()));
    }
    let numbers: Vec<i64> = region
        .split(',')
        .map(|part| part.trim().parse::<i64>())
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| anyhow!("region must be monitor, monitor:<name>, window:<class or title> or x,y,width,height"))?;
    match numbers.as_slice() {
        [x, y, w, h] if *w >= 8 && *h >= 8 => Ok(ScreenRegion::Rect(*x, *y, *w as u32, *h as u32)),
        _ => bail!(
            "region must be monitor, monitor:<name>, window:<class or title> or x,y,width,height (at least 8x8)"
        ),
    }
}

async fn capture_frame(region: &str) -> Result<Frame> {
    let (x, y, width, height, label) = match parse_screen_region(region)? {
        ScreenRegion::Monitor(name) => {
            let monitors: Value = serde_json::from_str(&hyprland_request("j/monitors")?)
                .context("unexpected hyprctl monitors output")?;
            let monitor = screenshot::pick_monitor(&monitors, name.as_deref())?;
            (
                monitor.x,
                monitor.y,
                monitor.width,
                monitor.height,
                format!("monitor {}", monitor.label),
            )
        }
        ScreenRegion::Window(selector) => {
            let client = match windows::find(&selector) {
                Ok(client) => client,
                Err(error) => {
                    let gone = selector != "active" && !windows::any_matches(&selector)?;
                    return Err(if gone { anyhow!(WINDOW_GONE) } else { error });
                }
            };
            windows::ensure_on_screen(&client)?;
            let at = |i: usize| client["at"][i].as_i64().unwrap_or(0);
            let size = |i: usize| client["size"][i].as_f64().unwrap_or(0.0).max(1.0);
            (
                at(0),
                at(1),
                size(0),
                size(1),
                format!("window {}", client["class"].as_str().unwrap_or(&selector)),
            )
        }
        ScreenRegion::Rect(x, y, w, h) => (x, y, w as f64, h as f64, format!("{x},{y} {w}x{h}")),
    };
    let scale = (SCREEN_FRAME_SIZE / width.max(height)).min(1.0);
    let output = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("grim")
            .args([
                "-g",
                &format!("{x},{y} {}x{}", width.round() as i64, height.round() as i64),
                "-s",
                &format!("{scale:.5}"),
                "-t",
                "ppm",
                "-",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("grim timed out")?
    .context("could not run grim")?;
    if !output.status.success() {
        bail!(
            "grim failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let (width, height, gray) = parse_ppm(&output.stdout)?;
    Ok(Frame {
        width,
        height,
        gray,
        label,
    })
}

/// A binary PPM (P6) as grayscale.
fn parse_ppm(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    let mut fields = Vec::new();
    let mut position = 0;
    while fields.len() < 4 && position < bytes.len() {
        match bytes[position] {
            b'#' => {
                while position < bytes.len() && bytes[position] != b'\n' {
                    position += 1;
                }
            }
            c if c.is_ascii_whitespace() => position += 1,
            _ => {
                let start = position;
                while position < bytes.len() && !bytes[position].is_ascii_whitespace() {
                    position += 1;
                }
                fields.push(String::from_utf8_lossy(&bytes[start..position]).into_owned());
            }
        }
    }
    position += 1; // The single whitespace after maxval.
    if fields.len() < 4 || fields[0] != "P6" {
        bail!("grim returned an unexpected image");
    }
    let width: usize = fields[1].parse().context("bad PPM width")?;
    let height: usize = fields[2].parse().context("bad PPM height")?;
    let max: u32 = fields[3].parse().context("bad PPM maxval")?;
    if max == 0 || max > 255 {
        bail!("unsupported PPM depth");
    }
    let pixels = bytes
        .get(position..position + width * height * 3)
        .context("the PPM image is truncated")?;
    let gray = pixels
        .chunks_exact(3)
        .map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8)
        .collect();
    Ok((width, height, gray))
}

/// The share of pixels (percent) that clearly differ between two frames.
/// `None` when they show different things: another size, or the monitor the
/// user moved on to.
fn difference(a: &Frame, b: &Frame) -> Option<f64> {
    if (a.width, a.height, &a.label) != (b.width, b.height, &b.label) || a.gray.is_empty() {
        return None;
    }
    let changed = a
        .gray
        .iter()
        .zip(&b.gray)
        .filter(|(x, y)| x.abs_diff(**y) > 24)
        .count();
    Some(changed as f64 * 100.0 / a.gray.len() as f64)
}

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!(
        "t{:x}",
        (now() as u64).wrapping_mul(31).wrapping_add(nanos as u64) & 0xffffff
    )
}

/// Name and parent of every process, by pid.
type Processes = HashMap<u32, (String, u32)>;

/// What started and exited between two scans.
fn process_events(
    previous: &Processes,
    current: &Processes,
    is_ours: impl Fn(u32) -> bool,
) -> Vec<Observed> {
    let name_in =
        |processes: &Processes, pid: &u32| processes.get(pid).map(|(name, _)| name.clone());
    let mut events = Vec::new();
    for (pid, (name, parent)) in current {
        let before = name_in(previous, pid).filter(|before| before != name);
        // A command the agent runs itself is no news to it.
        if (before.is_some() || !previous.contains_key(pid)) && !is_ours(*pid) {
            events.push((
                *pid,
                Observed::Process {
                    event: ProcessEvent::Start,
                    name: name.clone(),
                    pid: *pid,
                    swapped: before,
                    parent: name_in(current, parent),
                },
            ));
        }
    }
    for (pid, (name, parent)) in previous {
        let after = name_in(current, pid);
        if after.as_ref() != Some(name) {
            events.push((
                *pid,
                Observed::Process {
                    event: ProcessEvent::Exit,
                    name: name.clone(),
                    pid: *pid,
                    swapped: after,
                    parent: name_in(previous, parent),
                },
            ));
        }
    }
    events.sort_by_key(|(pid, _)| *pid);
    events.into_iter().map(|(_, event)| event).collect()
}

/// See [`process_name`] for the names.
fn scan_processes() -> Processes {
    let mut processes = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return processes;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        // `PID (NAME) STATE PARENT …`, and a name may contain anything.
        let stat = std::fs::read(entry.path().join("stat")).unwrap_or_default();
        let stat = String::from_utf8_lossy(&stat);
        let Some((comm, rest)) = stat
            .split_once('(')
            .and_then(|(_, rest)| rest.rsplit_once(')'))
        else {
            continue;
        };
        let parent = rest.split_whitespace().nth(1);
        let parent = parent.and_then(|pid| pid.parse().ok()).unwrap_or(0);
        let arguments = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let name = process_name(comm, &arguments);
        if !name.is_empty() {
            processes.insert(pid, (name, parent));
        }
    }
    processes
}

/// What a process is known as, from its `comm` and `cmdline` in /proc: the
/// program, and the script it runs ("python3 train.py"). The kernel cuts off
/// `comm` after 15 bytes.
fn process_name(comm: &str, arguments: &[u8]) -> String {
    const INTERPRETERS: [&str; 13] = [
        "python", "node", "bash", "sh", "dash", "zsh", "fish", "perl", "ruby", "lua", "deno",
        "bun", "java",
    ];
    // Some write all of their command line into the first argument.
    let end = arguments
        .iter()
        .rposition(|b| *b != 0)
        .map_or(0, |at| at + 1);
    let arguments = match &arguments[..end] {
        single if !single.contains(&0) => single.split(|b| *b == b' ').next().unwrap_or(single),
        several => several,
    };
    let mut arguments = arguments
        .split(|b| *b == 0)
        .map(|argument| String::from_utf8_lossy(argument).into_owned());
    let file = |path: &str| {
        let name = Path::new(path).file_name();
        name.map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    // Nix wraps programs as ".foo-wrapped", which may be cut off as well.
    let plain = |name: &str| -> String {
        let name = name.trim();
        match name.strip_prefix('.').and_then(|n| n.rsplit_once("-wrap")) {
            Some((wrapped, _)) => wrapped.to_owned(),
            None => name.trim_start_matches('.').to_owned(),
        }
    };
    let program = plain(&file(&arguments.next().unwrap_or_default()));
    let comm = plain(comm);
    let mut script = String::new();
    // `python3.14`, `lua5.4`
    let interpreter = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if INTERPRETERS.contains(&interpreter) {
        let mut module = false;
        for argument in arguments {
            match argument.as_str() {
                "" | "-c" | "-e" | "--eval" => break,
                "-m" | "-jar" => module = true,
                option if option.starts_with('-') && !module => {}
                path => {
                    script = plain(&file(path));
                    break;
                }
            }
        }
    }
    // Firefox calls itself "GeckoMain", so every name counts.
    let mut names = vec![program];
    for name in [script, comm] {
        if !names.iter().any(|known| known.contains(&name)) {
            names.push(name);
        }
    }
    names.retain(|name| !name.is_empty());
    names.join(" ")
}

/// Whether `ancestor` started a process, directly or through others that are
/// still running.
fn is_descendant(pid: u32, ancestor: u32) -> bool {
    let mut pid = pid as i32;
    // Deeper than any real process tree.
    for _ in 0..64 {
        match parent_of(pid) {
            Some(parent) if parent == ancestor as i32 => return true,
            Some(parent) if parent > 1 => pid = parent,
            _ => return false,
        }
    }
    false
}

/// What a trigger that waits for `wanted` has to know about a file or folder.
/// `None` when it can't be told right now, which doesn't mean it's gone.
fn snapshot(path: &Path, wanted: FileEvent) -> Option<Snapshot> {
    let details = |path: &Path| {
        let meta = std::fs::metadata(path)?;
        Ok((meta.modified().unwrap_or(UNIX_EPOCH), meta.len()))
    };
    let found = match std::fs::read_dir(path) {
        Ok(listing) => {
            let entries: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
            let detailed = matches!(wanted, FileEvent::Modified | FileEvent::Any)
                && entries.len() <= MAX_DETAILED;
            let mut found: Snapshot = entries
                .into_iter()
                .map(|path| {
                    let found = if detailed { details(&path).ok() } else { None };
                    (path, found)
                })
                .collect();
            // An empty folder is something else than none.
            found.insert(path.to_path_buf(), None);
            return Some(found);
        }
        Err(error) if error.kind() == ErrorKind::NotADirectory => details(path),
        Err(error) => Err(error),
    };
    match found {
        Ok(found) => Some(HashMap::from([(path.to_path_buf(), Some(found))])),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(HashMap::new()),
        Err(_) => None,
    }
}

/// Whether a new file is all there. Browsers and others download to a file
/// with a name of its own, some with an empty one beside it that already has
/// the final name (`a.pdf` and `a.pdf.part`). The file the user named
/// (`entry` is false) may be called anything.
fn is_complete(file: &Path, entry: bool, settled: Duration) -> bool {
    const PARTIAL: [&str; 6] = [
        "part",
        "crdownload",
        "partial",
        "download",
        "aria2",
        "opdownload",
    ];
    let extension = file.extension().and_then(|ext| ext.to_str());
    if entry && extension.is_some_and(|ext| PARTIAL.contains(&ext)) {
        return false;
    }
    let beside = |ext: &&str| {
        let mut name = file.as_os_str().to_owned();
        name.push(".");
        name.push(ext);
        Path::new(&name).exists()
    };
    if PARTIAL.iter().any(|ext| beside(&ext)) {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(file) else {
        return true; // Whatever it was, it's gone or out of reach.
    };
    // A time in the future is no reason to wait.
    let age = |time: std::io::Result<SystemTime>| time.ok()?.elapsed().ok();
    age(meta.modified()).is_none_or(|age| age >= settled)
        || age(meta.created()).is_some_and(|age| age >= ENDLESS)
}

/// Follows Hyprland's event socket.
async fn watch_windows(requests: mpsc::UnboundedSender<Request>) {
    loop {
        let mut windows = Windows::default();
        if let Ok(reply) = hyprland_request("j/clients")
            && let Ok(Value::Array(clients)) = serde_json::from_str::<Value>(&reply)
        {
            for client in clients {
                if let Some(address) = client["address"].as_str() {
                    windows.known.insert(
                        address.trim_start_matches("0x").to_owned(),
                        (
                            client["class"].as_str().unwrap_or_default().to_owned(),
                            client["title"].as_str().unwrap_or_default().to_owned(),
                        ),
                    );
                }
            }
        }
        if let Some(address) = windows::active_address() {
            let address = address.trim_start_matches("0x").to_owned();
            let named = windows.known.get(&address).cloned();
            windows.focused = named.map(|(class, title)| (address, class, title));
        }
        match windows::events().await {
            Ok(mut events) => {
                while let Some(line) = events.next().await {
                    if let Some(observed) = windows.event(&line)
                        && requests.send(Request::Observe(observed)).is_err()
                    {
                        return;
                    }
                }
            }
            Err(error) => eprintln!("reca: can't follow Hyprland events: {error:#}"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// What Hyprland's events said about the windows so far.
#[derive(Default)]
struct Windows {
    /// Address → class and title, so close events can be matched by them.
    known: HashMap<String, (String, String)>,
    /// `activewindow` tells the class and title; the address follows in an
    /// event of its own.
    named: Option<(String, String)>,
    /// The focused window's address, class and title.
    focused: Option<(String, String, String)>,
}

impl Windows {
    fn event(&mut self, line: &str) -> Option<Observed> {
        let (event, data) = line.split_once(">>")?;
        let (event, (class, title), before) = match event {
            "openwindow" => {
                let mut parts = data.splitn(4, ',');
                let address = parts.next()?.to_owned();
                let _workspace = parts.next()?;
                let class = parts.next()?.to_owned();
                let title = parts.next().unwrap_or_default().to_owned();
                self.known.insert(address, (class.clone(), title.clone()));
                (WindowEvent::Open, (class, title), None)
            }
            "closewindow" => {
                let window = self.known.remove(data.trim())?;
                (WindowEvent::Close, window, None)
            }
            "activewindow" => {
                let (class, title) = data.split_once(',')?;
                self.named = Some((class.to_owned(), title.to_owned()));
                return None;
            }
            "activewindowv2" => {
                // Without a class there's no window, or not one to tell yet.
                let Some((class, title)) = self.named.take().filter(|(class, _)| !class.is_empty())
                else {
                    self.focused = None;
                    return None;
                };
                let address = data.trim().to_owned();
                let last = self
                    .focused
                    .replace((address.clone(), class.clone(), title.clone()));
                let before = last
                    .filter(|(last, ..)| *last == address)
                    .map(|(_, class, title)| (class, title));
                (WindowEvent::Focus, (class, title), before)
            }
            "windowtitlev2" => {
                let (address, title) = data.split_once(',')?;
                let entry = self.known.get_mut(address)?;
                entry.1 = title.to_owned();
                (WindowEvent::Title, entry.clone(), None)
            }
            _ => return None,
        };
        Some(Observed::Window {
            event,
            class,
            title,
            before,
        })
    }
}

/// Watches desktop notifications with dbus-monitor.
fn watch_notifications(requests: mpsc::UnboundedSender<Request>) -> Result<Child> {
    let mut child = context::end_with_reca(&mut Command::new("dbus-monitor"))
        .args([
            "--session",
            "type='method_call',interface='org.freedesktop.Notifications',member='Notify'",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("could not run dbus-monitor")?;
    let stdout = child.stdout.take().context("dbus-monitor has no output")?;
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let mut parser = NotifyParser::default();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(observed) = parser.feed(&line)
                && requests.send(Request::Observe(observed)).is_err()
            {
                return;
            }
        }
    });
    Ok(child)
}

/// Collects Notify(app_name, replaces_id, app_icon, summary, body, …) calls
/// from dbus-monitor's text output.
#[derive(Default)]
struct NotifyParser {
    active: bool,
    args: Vec<String>,
    partial: Option<String>,
}

impl NotifyParser {
    fn feed(&mut self, line: &str) -> Option<Observed> {
        if line.starts_with("method call") {
            self.active = line.contains("member=Notify");
            self.args.clear();
            self.partial = None;
            return None;
        }
        if !self.active {
            return None;
        }
        let string = line.strip_prefix("   string ");
        let number = line.strip_prefix("   uint32 ");
        let next = string.is_some() || number.is_some() || line.starts_with("   array [");
        match self.partial.take() {
            // Quotes inside a text aren't marked, so a line that ends with
            // one ends the text only if another argument follows.
            Some(text) if next && text.len() > 1 && text.ends_with('"') => {
                self.args.push(unquote(&text));
            }
            Some(text) => {
                self.partial = Some(format!("{text}\n{line}"));
                return None;
            }
            None => {}
        }
        if let Some(number) = number {
            self.args.push(number.trim().to_owned());
        }
        self.partial = string.map(str::to_owned);
        if self.args.len() >= 5 {
            self.active = false;
            let args = std::mem::take(&mut self.args);
            return Some(Observed::Notification {
                app: args[0].clone(),
                summary: args[3].clone(),
                body: args[4].clone(),
            });
        }
        None
    }
}

fn unquote(value: &str) -> String {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
        .replace("\\\"", "\"")
}

/// The fish/bash hook that reports finished shell commands to RECA.
pub fn shell_hook(shell: &str) -> Result<String> {
    let exe = config::executable()?;
    let exe = exe.display();
    Ok(match shell {
        "fish" => format!(
            "# RECA Intuition: report finished commands (only matching triggers see them).\n\
             if status is-interactive\n\
             \x20   function __reca_postexec --on-event fish_postexec\n\
             \x20       set -l reca_status $status\n\
             \x20       set -l reca_duration $CMD_DURATION\n\
             \x20       test -S \"$XDG_RUNTIME_DIR/reca.sock\"; or return\n\
             \x20       command {exe} hook command --status $reca_status --duration-ms $reca_duration --cwd \"$PWD\" -- \"$argv[1]\" >/dev/null 2>&1 &\n\
             \x20       disown 2>/dev/null\n\
             \x20   end\n\
             end\n"
        ),
        "bash" => format!(
            "# RECA Intuition: report finished commands (only matching triggers see them).\n\
             __reca_prompt() {{\n\
             \x20 local reca_status=$? reca_line reca_seconds=$((SECONDS - ${{__reca_started:-SECONDS}}))\n\
             \x20 # With its number, so the same command counts each time.\n\
             \x20 reca_line=$(HISTTIMEFORMAT= history 1)\n\
             \x20 # What's there at the first prompt ran in an earlier shell.\n\
             \x20 if [[ -n ${{__reca_ready-}} && $reca_line != \"$__reca_last\" && -S $XDG_RUNTIME_DIR/reca.sock\n\
             \x20       && $reca_line =~ ^\\ *[0-9]+\\*?\\ *(.+)$ ]]; then\n\
             \x20   ({exe} hook command --status \"$reca_status\" --duration-ms \"$((reca_seconds * 1000))\" --cwd \"$PWD\" -- \"${{BASH_REMATCH[1]}}\" >/dev/null 2>&1 &)\n\
             \x20 fi\n\
             \x20 __reca_last=$reca_line __reca_ready=1\n\
             \x20 unset __reca_started\n\
             \x20 return $reca_status\n\
             }}\n\
             PROMPT_COMMAND=\"__reca_prompt${{PROMPT_COMMAND:+; $PROMPT_COMMAND}}\"\n\
             # Shown before each command; it only notes the time and shows nothing.\n\
             PS0=\"${{PS0-}}\"'${{SHELLOPTS:$((__reca_started = SECONDS, 0)):0}}'\n"
        ),
        other => bail!("unsupported shell {other:?}; use fish or bash"),
    })
}

fn fish_hook_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("fish/conf.d/reca.fish"))
}

fn shell_hook_installed() -> bool {
    fish_hook_path().is_some_and(|path| path.exists())
}

/// Installs the fish hook into conf.d (a plain file, so Home Manager's
/// generated config is left alone).
pub fn install_shell_hook() -> Result<PathBuf> {
    let path = fish_hook_path().context("no config directory")?;
    config::write_atomic(&path, shell_hook("fish")?.as_bytes())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(when: When) -> Trigger {
        Trigger {
            id: "t1".into(),
            name: "test".into(),
            when,
            prompt: "do it".into(),
            once: false,
            cooldown_seconds: 60,
            created_at: 0,
            last_fired: None,
            fire_count: 0,
            next_at: None,
        }
    }

    #[tokio::test]
    async fn triggers_fire_every_time_up_to_the_hourly_cap() {
        let (fired, mut messages) = mpsc::unbounded_channel();
        let (requests, _receiver) = mpsc::unbounded_channel();
        let path = std::env::temp_dir().join(format!("reca-triggers-{}", std::process::id()));
        let mut noisy = trigger(When::Process {
            event: ProcessEvent::Start,
            name: "x".into(),
        });
        noisy.cooldown_seconds = 0;
        let mut reminder = trigger(When::Time {
            at: Some("2030-01-01T06:00".into()),
            daily: None,
            days: Vec::new(),
            every_minutes: None,
        });
        reminder.id = "t2".into();
        reminder.once = true;
        let mut engine = Engine {
            path: path.clone(),
            triggers: vec![noisy, reminder],
            settings: config::Intuition {
                max_per_hour: 3,
                ..config::Intuition::default()
            },
            fired,
            requests,
            recent: VecDeque::new(),
            processes: None,
            files: HashMap::new(),
            settled: Duration::ZERO,
            notifications: NotificationWatch::default(),
            screens: HashMap::new(),
        };
        let mut count = || std::iter::from_fn(|| messages.try_recv().ok()).count();
        engine.fire("t1", "one".into());
        engine.fire("t1", "two".into());
        assert_eq!(count(), 2);
        engine.fire("t1", "three".into());
        engine.fire("t1", "over the cap".into());
        assert_eq!(count(), 1);
        // A one-time reminder still gets through.
        engine.fire("t2", "it is six".into());
        assert_eq!(count(), 1);
        // So does one for every morning.
        let mut daily = trigger(When::Time {
            at: None,
            daily: Some("08:00".into()),
            days: Vec::new(),
            every_minutes: None,
        });
        daily.id = "t3".into();
        engine.triggers.push(daily);
        engine.fire("t3", "it is eight".into());
        assert_eq!(count(), 1);
        // Switched off in the settings, nothing fires.
        engine.recent.clear();
        engine.settings.enabled = false;
        let started = Observed::Process {
            event: ProcessEvent::Start,
            name: "x".into(),
            pid: 1,
            swapped: None,
            parent: None,
        };
        engine.observe(started.clone());
        assert_eq!(count(), 0);
        engine.settings.enabled = true;
        engine.observe(started);
        assert_eq!(count(), 1);
        // A cooldown the user asked for holds.
        engine.recent.clear();
        engine.triggers[0].cooldown_seconds = 60;
        engine.fire("t1", "too soon".into());
        assert_eq!(count(), 0);
        let _ = std::fs::remove_file(path);
    }

    fn engine(triggers: Vec<Trigger>) -> (Engine, mpsc::UnboundedReceiver<Fired>) {
        let (fired, messages) = mpsc::unbounded_channel();
        let (requests, _) = mpsc::unbounded_channel();
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("reca-engine-{}-{count}", std::process::id());
        let engine = Engine {
            path: std::env::temp_dir().join(name),
            triggers,
            settings: config::Intuition::default(),
            fired,
            requests,
            recent: VecDeque::new(),
            processes: None,
            files: HashMap::new(),
            settled: Duration::ZERO,
            notifications: NotificationWatch::default(),
            screens: HashMap::new(),
        };
        (engine, messages)
    }

    #[test]
    fn a_burst_of_files_fires_once() {
        let folder = std::env::temp_dir().join(format!("reca-burst-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut watch = trigger(When::File {
            path: folder.display().to_string(),
            event: FileEvent::Created,
        });
        watch.cooldown_seconds = 0;
        let (mut engine, mut messages) = engine(vec![watch]);
        engine.poll_files();
        for index in 10..35 {
            std::fs::write(folder.join(format!("{index}.txt")), "x").unwrap();
        }
        engine.poll_files();
        let message = messages.try_recv().unwrap().message;
        assert!(message.contains("10.txt was created; ") && message.contains("19.txt"));
        assert!(message.contains(" (it is now ") && message.contains(")."));
        assert!(!message.contains("20.txt") && message.contains("and 15 more"));
        assert!(messages.try_recv().is_err());
        assert_eq!((engine.recent.len(), engine.triggers[0].fire_count), (1, 1));
        // The next one is news again.
        std::fs::write(folder.join("late.txt"), "x").unwrap();
        engine.poll_files();
        assert!(
            messages
                .try_recv()
                .unwrap()
                .message
                .contains("late.txt was created ")
        );
        std::fs::remove_dir_all(folder).unwrap();
        let _ = std::fs::remove_file(&engine.path);
    }

    #[test]
    fn unfinished_files_are_no_news() {
        let folder = std::env::temp_dir().join(format!("reca-dl-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let at = |name: &str| folder.join(name);
        let (mut engine, mut messages) = engine(vec![trigger(When::File {
            path: folder.display().to_string(),
            event: FileEvent::Created,
        })]);
        engine.triggers[0].cooldown_seconds = 0;
        engine.poll_files();
        let mut fired = |engine: &mut Engine| {
            engine.poll_files();
            messages.try_recv().ok().map(|fired| fired.message)
        };
        // As Firefox and Chromium do it.
        for name in ["a.pdf.part", "a.pdf", "Unconfirmed 7.crdownload"] {
            std::fs::write(at(name), "x").unwrap();
            assert_eq!(fired(&mut engine), None, "{name}");
        }
        std::fs::rename(at("a.pdf.part"), at("a.pdf")).unwrap();
        assert!(fired(&mut engine).unwrap().contains("a.pdf was created "));
        std::fs::rename(at("Unconfirmed 7.crdownload"), at("b.zip")).unwrap();
        assert!(fired(&mut engine).unwrap().contains("b.zip was created "));
        // A copy that takes a while.
        engine.settled = Duration::from_secs(3);
        let copy = std::fs::File::create(at("c.iso")).unwrap();
        assert_eq!(fired(&mut engine), None);
        copy.set_modified(SystemTime::now() - Duration::from_secs(4))
            .unwrap();
        assert!(fired(&mut engine).unwrap().contains("c.iso was created "));
        assert_eq!(fired(&mut engine), None);
        std::fs::remove_dir_all(folder).unwrap();
        let _ = std::fs::remove_file(&engine.path);
    }

    #[test]
    fn conditions_a_trigger_doesnt_have_are_refused() {
        let (mut engine, _messages) = engine(Vec::new());
        let mut set = |when: Value| {
            let request = json!({"name": "x", "prompt": "y", "when": when});
            engine.set(&request).map_err(|error| error.to_string())
        };
        for (when, complaint) in [
            (
                json!({"type": "window", "event": "open", "name": "steam"}),
                "class, title",
            ),
            (
                json!({"type": "file", "path": "/tmp", "event": "any", "pattern": "*.pdf"}),
                "\"pattern\"",
            ),
            (
                json!({"type": "time", "every_minutes": 30, "days": ["mon"]}),
                "days only goes",
            ),
        ] {
            let error = set(when).unwrap_err();
            assert!(error.contains(complaint), "{error}");
        }
        for when in [
            json!({"type": "window", "event": "open", "class": "steam", "title": null}),
            json!({"type": "time", "every_minutes": 30, "days": []}),
            json!({"type": "time", "daily": "09:00", "days": ["mon"]}),
            json!({"type": "command", "match": "cargo", "failed_only": true}),
            json!({"type": "screen", "event": "still", "region": "monitor", "still_seconds": 5}),
        ] {
            set(when).unwrap();
        }
        let _ = std::fs::remove_file(&engine.path);
    }

    #[test]
    fn folders_appear_and_disappear() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("reca-folder-{}", std::process::id()));
        for (event, word) in [("created", "created"), ("deleted", "deleted")] {
            let _ = std::fs::remove_dir_all(&folder);
            let (mut engine, mut messages) = engine(Vec::new());
            if event == "deleted" {
                std::fs::create_dir(&folder).unwrap();
            }
            let request = json!({"name": "folder", "prompt": "Say so.",
                "when": {"type": "file", "path": folder, "event": event}});
            engine.set(&request).unwrap();
            engine.poll_files();
            assert!(messages.try_recv().is_err());
            // Nothing in it, and still news.
            if event == "deleted" {
                std::fs::remove_dir(&folder).unwrap();
            } else {
                std::fs::create_dir(&folder).unwrap();
            }
            engine.poll_files();
            let message = messages.try_recv().unwrap().message;
            assert!(message.contains(&format!("{} was {word} ", folder.display())));
            let _ = std::fs::remove_file(&engine.path);
        }

        // One that can't be looked into right now hasn't lost its files.
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "x").unwrap();
        let (mut engine, mut messages) = engine(vec![trigger(When::File {
            path: folder.display().to_string(),
            event: FileEvent::Any,
        })]);
        engine.poll_files();
        let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
        mode(0o000).unwrap();
        engine.poll_files();
        mode(0o700).unwrap();
        engine.poll_files();
        assert!(messages.try_recv().is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn triggers_count_from_the_moment_theyre_set() {
        let folder = std::env::temp_dir().join(format!("reca-set-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("old.txt"), "x").unwrap();
        let (mut engine, mut messages) = engine(Vec::new());
        let set = |engine: &mut Engine, id: Value, event: &str| {
            let request = json!({"id": id, "name": "build done", "prompt": "Say so.",
                "when": {"type": "file", "path": folder, "event": event}});
            engine.set(&request).unwrap()["id"].clone()
        };
        let id = set(&mut engine, Value::Null, "created");
        // Before RECA has looked at the folder even once.
        std::fs::write(folder.join("new.txt"), "x").unwrap();
        std::fs::write(folder.join("old.txt"), "changed").unwrap();
        engine.poll_files();
        let message = messages.try_recv().unwrap().message;
        assert!(message.contains("new.txt was created ") && !message.contains("old.txt"));
        // Names only: nothing here waits for contents.
        assert!(
            engine
                .files
                .values()
                .flat_map(HashMap::values)
                .all(Option::is_none)
        );

        // By name works too, as it does for deleting; no second trigger.
        assert_eq!(set(&mut engine, json!("build done"), "modified"), id);
        assert_eq!(set(&mut engine, id.clone(), "modified"), id);
        assert_eq!(engine.triggers.len(), 1);
        std::fs::write(folder.join("old.txt"), "changed again").unwrap();
        std::fs::remove_file(folder.join("new.txt")).unwrap();
        engine.poll_files();
        let message = messages.try_recv().unwrap().message;
        assert!(message.contains("old.txt was modified ") && !message.contains("new.txt"));
        engine.poll_files();
        assert!(messages.try_recv().is_err());
        std::fs::remove_dir_all(folder).unwrap();
        let _ = std::fs::remove_file(&engine.path);
    }

    #[test]
    fn processes_are_known_by_program_and_script() {
        for (comm, arguments, name) in [
            ("firefox\n", "/usr/bin/firefox\0--new-tab\0", "firefox"),
            (
                "python3\n",
                "python3\0-u\0./train.py\0--fast\0",
                "python3 train.py",
            ),
            (
                "deploy",
                "/bin/python3.14\0/opt/deploy\0",
                "python3.14 deploy",
            ),
            (
                ".yt-dlp-wrapped",
                "/x/python3.14\0/y/.yt-dlp-wrapped\0",
                "python3.14 yt-dlp",
            ),
            (
                "python3",
                "python3\0-m\0http.server\0",
                "python3 http.server",
            ),
            (
                "java",
                "java\0-Xmx4G\0-jar\0/srv/server.jar\0nogui\0",
                "java server.jar",
            ),
            ("bash", "bash\0-c\0cargo build\0", "bash"),
            ("bash", "-bash\0", "-bash"),
            (
                ".telegram-deskt",
                "/nix/x/bin/.telegram-desktop-wrapped\0",
                "telegram-desktop",
            ),
            ("kworker/0:1", "", "kworker/0:1"),
            ("GeckoMain", "firefox\0", "firefox GeckoMain"),
            (
                "chromium",
                "/x/chromium --type=renderer --url=/a/b\0\0\0",
                "chromium",
            ),
        ] {
            assert_eq!(process_name(comm, arguments.as_bytes()), name);
        }
    }

    #[test]
    fn a_program_that_replaces_another_starts_and_ends_it() {
        // Who started a process is in its number here.
        let scan = |processes: &[(u32, &str)]| -> Processes {
            let named = processes
                .iter()
                .map(|(pid, name)| (*pid, (name.to_string(), pid / 10)));
            named.collect()
        };
        let events = process_events(
            &scan(&[(1, "init"), (5, "cargo"), (6, "sh game.sh"), (7, "vim")]),
            &scan(&[
                (1, "init"),
                (5, "server"),
                (6, "game"),
                (8, "cat"),
                (9, "ls"),
            ]),
            |pid| pid == 9,
        );
        let fires = |name: &str, event: ProcessEvent| {
            let name = name.into();
            let trigger = trigger(When::Process { name, event });
            events.iter().filter(|seen| trigger.accepts(seen)).count()
        };
        use ProcessEvent::{Exit, Start};
        assert_eq!((fires("cargo", Exit), fires("server", Start)), (1, 1));
        // The script was known by the same name already.
        assert_eq!((fires("game", Start), fires("game", Exit)), (0, 0));
        assert_eq!((fires("vim", Exit), fires("cat", Start)), (1, 1));
        assert_eq!((fires("init", Start), fires("ls", Start)), (0, 0));

        // A tab's process ends, and later the browser with the other one.
        let all = [(7, "firefox"), (70, "firefox tab"), (71, "firefox tab")];
        let fewer = [(7, "firefox"), (71, "firefox tab")];
        let exits = |before: &[(u32, &str)], after: &[(u32, &str)]| {
            let trigger = trigger(When::Process {
                name: "firefox".into(),
                event: Exit,
            });
            let events = process_events(&scan(before), &scan(after), |_| false);
            events.iter().filter(|seen| trigger.accepts(seen)).count()
        };
        assert_eq!((exits(&all, &fewer), exits(&fewer, &[])), (0, 1));
    }

    #[test]
    fn processes_the_agent_starts_are_no_news() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        assert!(is_descendant(child.id(), std::process::id()));
        assert!(!is_descendant(std::process::id(), child.id()));
        assert!(!is_descendant(u32::MAX, std::process::id()));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Runs the hook in a real interactive bash, reporting to a script.
    #[test]
    fn the_bash_hook_reports_each_command_once() {
        let folder = std::env::temp_dir().join(format!("reca-bash-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(folder.join("reca.sock")).unwrap();
        let exe = config::executable().unwrap().display().to_string();
        let hook = shell_hook("bash").unwrap();
        // In place of RECA: note the arguments.
        let hook = hook.replace(&exe, "note");
        let script = format!(
            "note() {{ printf '%s|' \"${{@:3}}\" >> {0}/seen; echo >> {0}/seen; }}\n\
             history -s 'from another shell'\n{hook}",
            folder.display()
        );
        std::fs::write(folder.join("rc"), script).unwrap();
        let mut bash = std::process::Command::new("bash")
            .args(["--noprofile", "--rcfile"])
            .arg(folder.join("rc"))
            .arg("-i")
            .env("XDG_RUNTIME_DIR", &folder)
            .env("HISTFILE", "")
            .env_remove("PROMPT_COMMAND")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut input = bash.stdin.take().unwrap();
        for line in [
            "cd /",
            "false",
            "",
            "false",
            "sleep 1.1",
            "echo '7 up' && (exit 3)",
        ] {
            std::io::Write::write_all(&mut input, format!("{line}\n").as_bytes()).unwrap();
        }
        drop(input);
        bash.wait().unwrap();
        let mut seen = String::new();
        for _ in 0..50 {
            seen = std::fs::read_to_string(folder.join("seen")).unwrap_or_default();
            if seen.lines().count() == 5 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // They report in the background, so in any order.
        let mut lines: Vec<&str> = seen.lines().collect();
        lines.sort();
        let slept = lines.remove(1);
        assert!(slept.starts_with("--status|0|--duration-ms|"), "{seen}");
        assert!(
            ["1000", "2000"].contains(&slept.split('|').nth(3).unwrap()),
            "{seen}"
        );
        assert_eq!(
            lines,
            [
                "--status|0|--duration-ms|0|--cwd|/|--|cd /|",
                "--status|1|--duration-ms|0|--cwd|/|--|false|",
                "--status|1|--duration-ms|0|--cwd|/|--|false|",
                "--status|3|--duration-ms|0|--cwd|/|--|echo '7 up' && (exit 3)|",
            ]
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn repeats_the_computer_slept_through_are_skipped() {
        let every = When::Time {
            at: None,
            daily: None,
            days: Vec::new(),
            every_minutes: Some(30),
        };
        let at = When::Time {
            at: Some("2026-01-01T06:00".into()),
            daily: None,
            days: Vec::new(),
            every_minutes: None,
        };
        let due = |id: &str, when: &When, ago: i64| Trigger {
            id: id.into(),
            name: id.into(),
            next_at: Some(now() - ago),
            once: matches!(when, When::Time { at: Some(_), .. }),
            ..trigger(when.clone())
        };
        let (mut engine, mut messages) = engine(vec![
            due("on time", &every, 1),
            due("slept through", &every, 3 * 3600),
            due("reminder", &at, 3 * 3600),
        ]);
        engine.check_time();
        let on_time = messages.try_recv().unwrap();
        assert!(on_time.message.contains("\"on time\"") && on_time.reminder.is_none());
        let reminder = messages.try_recv().unwrap();
        assert!(reminder.message.contains("\"reminder\""));
        assert_eq!(reminder.reminder.as_deref(), Some("reminder: do it"));
        assert!(messages.try_recv().is_err());
        // Both repeats go on from here; the reminder is done.
        assert_eq!(engine.triggers.len(), 2);
        assert!(engine.triggers.iter().all(|t| t.next_at > Some(now())));
        let _ = std::fs::remove_file(&engine.path);
    }

    #[test]
    fn recas_own_doings_fire_nothing() {
        let notification = |app: &str| Observed::Notification {
            app: app.into(),
            summary: "Tea".into(),
            body: String::new(),
        };
        let window = |class: &str| Observed::Window {
            event: WindowEvent::Open,
            class: class.into(),
            title: String::new(),
            before: None,
        };
        assert!(notification(media::NOTIFIER).is_ours() && window("reca-panel").is_ours());
        assert!(!notification("vesktop").is_ours() && !window("firefox").is_ours());
    }

    #[tokio::test]
    async fn a_missing_dbus_monitor_isnt_tried_every_second() {
        let mut watch = NotificationWatch::default();
        let tries = std::cell::Cell::new(0);
        let start = || {
            tries.set(tries.get() + 1);
            bail!("not there")
        };
        for _ in 0..5 {
            watch.update(true, start);
        }
        assert_eq!(tries.get(), 1);
        // Later the pauses grow, up to a few minutes.
        watch.started = Instant::now().checked_sub(Duration::from_secs(2));
        watch.update(true, start);
        watch.started = Instant::now().checked_sub(Duration::from_secs(2));
        watch.update(true, start);
        assert_eq!((tries.get(), watch.failures), (2, 2));
        // One that runs is left alone, and stopped when nobody needs it.
        watch.started = None;
        watch.update(true, || {
            Ok(Command::new("sleep").arg("5").kill_on_drop(true).spawn()?)
        });
        watch.update(true, start);
        assert_eq!(tries.get(), 2);
        watch.update(false, start);
        assert!(watch.child.is_none() && watch.failures == 0);
    }

    #[test]
    fn text_matching_is_case_insensitive_with_alternatives() {
        assert!(matches(&None, "anything"));
        assert!(matches(&Some("Steam|discord".into()), "vesktop Discord"));
        assert!(!matches(&Some("firefox".into()), "chromium"));
    }

    #[test]
    fn window_and_command_triggers_match_events() {
        let window = trigger(When::Window {
            event: WindowEvent::Open,
            class: Some("steam".into()),
            title: None,
        });
        assert!(window.accepts(&Observed::Window {
            event: WindowEvent::Open,
            class: "steam".into(),
            title: "Steam".into(),
            before: None,
        }));
        assert!(!window.accepts(&Observed::Window {
            event: WindowEvent::Close,
            class: "steam".into(),
            title: String::new(),
            before: None,
        }));
        let failing = trigger(When::Command {
            contains: Some("cargo".into()),
            failed_only: true,
            min_duration_seconds: None,
        });
        let run = |status| Observed::Command {
            line: "cargo build".into(),
            status,
            duration_ms: 1000,
            cwd: "/tmp".into(),
        };
        assert!(failing.accepts(&run(101)));
        assert!(!failing.accepts(&run(130)));
        assert!(!failing.accepts(&run(0)));
    }

    #[test]
    fn hyprland_events_are_parsed() {
        let mut windows = Windows::default();
        let open = windows.event("openwindow>>abc123,2,firefox,Mozilla Firefox, again");
        assert_eq!(
            open,
            Some(Observed::Window {
                event: WindowEvent::Open,
                class: "firefox".into(),
                title: "Mozilla Firefox, again".into(),
                before: None,
            })
        );
        let title = windows.event("windowtitlev2>>abc123,New tab");
        assert!(matches!(
            title,
            Some(Observed::Window {
                event: WindowEvent::Title,
                ..
            })
        ));
        let close = windows.event("closewindow>>abc123");
        assert_eq!(
            close,
            Some(Observed::Window {
                event: WindowEvent::Close,
                class: "firefox".into(),
                title: "New tab".into(),
                before: None,
            })
        );
        assert_eq!(windows.event("workspace>>2"), None);
    }

    #[test]
    fn focus_triggers_dont_fire_for_every_new_title() {
        let focus = |class: Option<&str>, title: Option<&str>| {
            trigger(When::Window {
                event: WindowEvent::Focus,
                class: class.map(str::to_owned),
                title: title.map(str::to_owned),
            })
        };
        let (firefox, youtube) = (focus(Some("firefox"), None), focus(None, Some("youtube")));
        let mut windows = Windows::default();
        // Hyprland repeats both events when the focused window's title changes.
        let mut fires = |address: &str, named: &str| {
            assert_eq!(windows.event(&format!("activewindow>>{named}")), None);
            let seen = windows.event(&format!("activewindowv2>>{address}"));
            [&firefox, &youtube].map(|t| seen.as_ref().is_some_and(|seen| t.accepts(seen)))
        };
        assert_eq!(fires("a1", "firefox,News"), [true, false]);
        assert_eq!(fires("a1", "firefox,News (1)"), [false, false]);
        // Switching to a tab that a trigger waits for still counts, once.
        assert_eq!(fires("a1", "firefox,Cats - YouTube"), [false, true]);
        assert_eq!(fires("a1", "firefox,Dogs, too - YouTube"), [false, false]);
        assert_eq!(fires("b2", "kitty,fish"), [false, false]);
        assert_eq!(fires("a1", "firefox,Dogs, too - YouTube"), [true, true]);
        // Nothing has focus for a while.
        assert_eq!(fires("", ","), [false, false]);
        assert_eq!(fires("a1", "firefox,News"), [true, false]);
        // Another window of the same program.
        assert_eq!(fires("c3", "firefox,News"), [true, false]);
    }

    #[test]
    fn notifications_are_parsed_from_dbus_monitor() {
        let mut parser = NotifyParser::default();
        let lines = [
            "method call time=1.0 sender=:1.9 -> destination=:1.2 serial=7 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=Notify",
            "   string \"vesktop\"",
            "   uint32 0",
            "   string \"\"",
            "   string \"phrolova\"",
            "   string \"two",
            "called \"lines\"",
            "",
            "and more\"",
            "   array [",
        ];
        let mut found = None;
        for line in lines {
            if let Some(observed) = parser.feed(line) {
                found = Some(observed);
            }
        }
        assert_eq!(
            found,
            Some(Observed::Notification {
                app: "vesktop".into(),
                summary: "phrolova".into(),
                body: "two\ncalled \"lines\"\n\nand more".into()
            })
        );
    }

    #[test]
    fn time_triggers_compute_their_next_moment() {
        let after = Local.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        let daily = When::Time {
            at: None,
            daily: Some("18:30".into()),
            days: vec![],
            every_minutes: None,
        };
        let next = next_time(&daily, after, 0).unwrap().unwrap();
        assert_eq!(
            next,
            Local
                .with_ymd_and_hms(2026, 12, 20, 18, 30, 0)
                .unwrap()
                .timestamp()
        );
        // 2026-12-20 is a Sunday; the next Monday at 09:00.
        let weekly = When::Time {
            at: None,
            daily: Some("09:00".into()),
            days: vec!["monday".into()],
            every_minutes: None,
        };
        let next = next_time(&weekly, after, 0).unwrap().unwrap();
        assert_eq!(
            next,
            Local
                .with_ymd_and_hms(2026, 12, 21, 9, 0, 0)
                .unwrap()
                .timestamp()
        );
        let every = When::Time {
            at: None,
            daily: None,
            days: vec![],
            every_minutes: Some(30),
        };
        let anchor = after.timestamp() - 45 * 60;
        assert_eq!(
            next_time(&every, after, anchor).unwrap(),
            Some(anchor + 60 * 60)
        );
        let too_often = When::Time {
            at: None,
            daily: None,
            days: vec![],
            every_minutes: Some(1),
        };
        assert!(next_time(&too_often, after, 0).is_err());
        let both = When::Time {
            at: Some("2026-12-24T18:00".into()),
            daily: Some("10:00".into()),
            days: vec![],
            every_minutes: None,
        };
        assert!(next_time(&both, after, 0).is_err());
        let at = When::Time {
            at: Some("2026-12-24T18:00".into()),
            daily: None,
            days: vec![],
            every_minutes: None,
        };
        assert_eq!(
            next_time(&at, after, 0).unwrap(),
            Some(
                Local
                    .with_ymd_and_hms(2026, 12, 24, 18, 0, 0)
                    .unwrap()
                    .timestamp()
            )
        );
    }

    #[test]
    fn screen_regions_parse() {
        assert_eq!(
            parse_screen_region("monitor").unwrap(),
            ScreenRegion::Monitor(None)
        );
        assert_eq!(
            parse_screen_region("monitor:DP-4").unwrap(),
            ScreenRegion::Monitor(Some("DP-4".into()))
        );
        assert_eq!(
            parse_screen_region("window:firefox").unwrap(),
            ScreenRegion::Window("firefox".into())
        );
        assert_eq!(
            parse_screen_region("10, 20, 300, 200").unwrap(),
            ScreenRegion::Rect(10, 20, 300, 200)
        );
        assert!(parse_screen_region("10,20,3,3").is_err());
        assert!(parse_screen_region("somewhere").is_err());
    }

    #[test]
    fn frames_parse_and_compare() {
        let mut ppm = b"P6\n# grim\n2 2\n255\n".to_vec();
        ppm.extend_from_slice(&[255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 255]);
        let (width, height, gray) = parse_ppm(&ppm).unwrap();
        assert_eq!((width, height), (2, 2));
        assert_eq!(gray, [255, 0, 76, 29]);
        let frame = |gray: Vec<u8>| Frame {
            width: 2,
            height: 2,
            gray,
            label: String::new(),
        };
        assert_eq!(
            difference(&frame(vec![0; 4]), &frame(vec![0, 0, 0, 200])),
            Some(25.0)
        );
        assert_eq!(
            difference(&frame(vec![0; 4]), &frame(vec![10; 4])),
            Some(0.0)
        );
        let elsewhere = Frame {
            label: "monitor DP-4".into(),
            ..frame(vec![200; 4])
        };
        assert_eq!(difference(&frame(vec![0; 4]), &elsewhere), None);
        assert!(parse_ppm(b"P3\n1 1\n255\n").is_err());
    }

    #[test]
    fn a_watched_window_that_closes_is_news() {
        for event in [ScreenEvent::Still, ScreenEvent::Change] {
            let mut watch = trigger(When::Screen {
                region: "window:installer".into(),
                event,
                threshold_percent: None,
                still_seconds: None,
            });
            watch.cooldown_seconds = 0;
            let (mut engine, mut messages) = engine(vec![watch]);
            let mut seen = |engine: &mut Engine, frame: Result<Frame>| {
                engine.screen_frame("t1".into(), "window:installer", frame);
                messages.try_recv().ok().map(|fired| fired.message)
            };
            let frame = || Frame {
                width: 1,
                height: 1,
                gray: vec![0],
                label: "window installer".into(),
            };
            let gone = || Err(anyhow!(WINDOW_GONE));
            // It isn't there yet, then on another workspace, then closed.
            assert_eq!(seen(&mut engine, gone()), None);
            assert_eq!(seen(&mut engine, Ok(frame())), None);
            assert_eq!(seen(&mut engine, Err(anyhow!("not on screen"))), None);
            let message = seen(&mut engine, gone()).unwrap();
            assert!(message.contains("(window:installer) is gone"), "{message}");
            assert_eq!(seen(&mut engine, gone()), None);
            let _ = std::fs::remove_file(&engine.path);
        }
    }

    #[test]
    fn screen_triggers_match_their_own_frames() {
        let watch = trigger(When::Screen {
            region: "monitor".into(),
            event: ScreenEvent::Still,
            threshold_percent: None,
            still_seconds: Some(5),
        });
        let observed = |trigger: &str| Observed::Screen {
            trigger: trigger.into(),
            event: ScreenEvent::Still,
            region: "monitor DP-4".into(),
            percent: 0.0,
            still_seconds: 5,
        };
        assert!(watch.accepts(&observed("t1")));
        assert!(!watch.accepts(&observed("t2")));
        assert!(watch.describe().contains("settles for 5s"));
    }
}
