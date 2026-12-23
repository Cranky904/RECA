//! Real desktop input for computer use: a Wayland virtual keyboard
//! (zwp_virtual_keyboard_v1) and virtual pointer (zwlr_virtual_pointer_v1),
//! which reach every application the way physical devices do. Absolute
//! cursor moves go through Hyprland's IPC socket.
//!
//! The devices live on one thread so held keys and buttons persist between
//! tool calls. The keyboard uses its own generated keymap that contains just
//! the keysyms RECA needs (like wtype), so any Unicode text can be typed
//! regardless of the user's layout.

use anyhow::{Context, Result, anyhow, bail};
use std::{
    collections::BTreeSet,
    io::{Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc as std_mpsc,
    },
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_pointer::{Axis, AxisSource, ButtonState},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
    },
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Modifier {
    Shift,
    Ctrl,
    Alt,
    Super,
    AltGr,
}

impl Modifier {
    const ALL: [Modifier; 5] = [Self::Shift, Self::Ctrl, Self::Alt, Self::Super, Self::AltGr];

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "shift" => Self::Shift,
            "ctrl" | "control" | "ctl" => Self::Ctrl,
            "alt" | "option" => Self::Alt,
            "super" | "win" | "windows" | "meta" | "cmd" | "command" | "logo" | "mod4" => {
                Self::Super
            }
            "altgr" | "alt_gr" => Self::AltGr,
            _ => return None,
        })
    }

    /// Index in the generated keymap (so keycode = 9 + index).
    fn slot(self) -> usize {
        self as usize
    }

    fn keysym(self) -> &'static str {
        match self {
            Self::Shift => "Shift_L",
            Self::Ctrl => "Control_L",
            Self::Alt => "Alt_L",
            Self::Super => "Super_L",
            Self::AltGr => "ISO_Level3_Shift",
        }
    }

    fn xkb_modifier(self) -> &'static str {
        match self {
            Self::Shift => "Shift",
            Self::Ctrl => "Control",
            Self::Alt => "Mod1",
            Self::Super => "Mod4",
            Self::AltGr => "Mod5",
        }
    }

    fn mask(self) -> u32 {
        match self {
            Self::Shift => 1,
            Self::Ctrl => 4,
            Self::Alt => 8,
            Self::Super => 64,
            Self::AltGr => 128,
        }
    }
}

/// A key chord such as `ctrl+shift+t`. `key` is an XKB keysym literal; it is
/// absent for modifier-only chords (`super` alone opens a launcher).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: Vec<Modifier>,
    pub key: Option<String>,
}

impl Chord {
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            bail!("empty key");
        }
        // "+" alone, or a trailing "++" (ctrl++), means the plus key.
        let mut parts: Vec<String> = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            match rest.find('+') {
                Some(0) => {
                    parts.push("+".into());
                    rest = &rest[1..];
                    rest = rest.strip_prefix('+').unwrap_or(rest);
                }
                Some(index) => {
                    parts.push(rest[..index].to_owned());
                    rest = &rest[index + 1..];
                }
                None => {
                    parts.push(rest.to_owned());
                    rest = "";
                }
            }
        }
        let mut modifiers = Vec::new();
        let mut key = None;
        for part in &parts {
            let lower = part.trim().to_lowercase();
            if let Some(modifier) = Modifier::parse(&lower) {
                if !modifiers.contains(&modifier) {
                    modifiers.push(modifier);
                }
                continue;
            }
            if key.is_some() {
                bail!("{text:?} names more than one non-modifier key; send them separately");
            }
            key = Some(key_keysym(part.trim())?);
        }
        // "G" alone is the capital letter; in "Ctrl+C" it's just the key.
        if modifiers.is_empty()
            && let [letter] = text.as_bytes()
            && letter.is_ascii_uppercase()
        {
            modifiers.push(Modifier::Shift);
        }
        Ok(Self { modifiers, key })
    }
}

/// Maps a key name to an XKB keysym literal for the generated keymap.
fn key_keysym(name: &str) -> Result<String> {
    let mut characters = name.chars();
    if let (Some(character), None) = (characters.next(), characters.clone().next()) {
        // Letters get both levels so Shift works as on a real keyboard
        // (shift+a types "A", ctrl+shift+t is the usual shortcut).
        if character.is_ascii_alphabetic() {
            return Ok(format!(
                "{}, {}",
                character.to_ascii_lowercase(),
                character.to_ascii_uppercase()
            ));
        }
        return Ok(char_keysym(character));
    }
    let lower = name.to_lowercase().replace([' ', '-'], "_");
    let named = match lower.as_str() {
        "enter" | "return" => "Return",
        "tab" => "Tab",
        "esc" | "escape" => "Escape",
        "space" | "spacebar" => "space",
        "backspace" => "BackSpace",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "page_up" | "pgup" | "prior" => "Prior",
        "pagedown" | "page_down" | "pgdn" | "next" => "Next",
        "up" | "arrowup" | "arrow_up" => "Up",
        "down" | "arrowdown" | "arrow_down" => "Down",
        "left" | "arrowleft" | "arrow_left" => "Left",
        "right" | "arrowright" | "arrow_right" => "Right",
        "print" | "printscreen" | "print_screen" | "prtsc" => "Print",
        "menu" | "contextmenu" | "context_menu" => "Menu",
        "capslock" | "caps_lock" => "Caps_Lock",
        "numlock" | "num_lock" => "Num_Lock",
        "scrolllock" | "scroll_lock" => "Scroll_Lock",
        "pause" | "break" => "Pause",
        "plus" => "plus",
        "minus" => "minus",
        "volumeup" | "volume_up" => "XF86AudioRaiseVolume",
        "volumedown" | "volume_down" => "XF86AudioLowerVolume",
        "mute" | "volumemute" | "volume_mute" => "XF86AudioMute",
        "playpause" | "play_pause" | "play" | "media_play" => "XF86AudioPlay",
        "nexttrack" | "next_track" | "media_next" => "XF86AudioNext",
        "prevtrack" | "previoustrack" | "prev_track" | "media_previous" => "XF86AudioPrev",
        "brightnessup" | "brightness_up" => "XF86MonBrightnessUp",
        "brightnessdown" | "brightness_down" => "XF86MonBrightnessDown",
        _ => "",
    };
    if !named.is_empty() {
        return Ok(named.to_owned());
    }
    if let Some(number) = lower.strip_prefix('f')
        && let Ok(number) = number.parse::<u8>()
        && (1..=24).contains(&number)
    {
        return Ok(format!("F{number}"));
    }
    // Raw XKB names for media and keypad keys (XF86Calculator, KP_Enter…).
    let raw_ok = (name.starts_with("XF86") || name.starts_with("KP_"))
        && name.len() <= 40
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if raw_ok {
        return Ok(name.to_owned());
    }
    bail!("unknown key name {name:?}")
}

/// The keysym for a typed character.
fn char_keysym(character: char) -> String {
    let named = match character {
        '\n' | '\r' => "Return",
        '\t' => "Tab",
        ' ' => "space",
        '!' => "exclam",
        '"' => "quotedbl",
        '#' => "numbersign",
        '$' => "dollar",
        '%' => "percent",
        '&' => "ampersand",
        '\'' => "apostrophe",
        '(' => "parenleft",
        ')' => "parenright",
        '*' => "asterisk",
        '+' => "plus",
        ',' => "comma",
        '-' => "minus",
        '.' => "period",
        '/' => "slash",
        ':' => "colon",
        ';' => "semicolon",
        '<' => "less",
        '=' => "equal",
        '>' => "greater",
        '?' => "question",
        '@' => "at",
        '[' => "bracketleft",
        '\\' => "backslash",
        ']' => "bracketright",
        '^' => "asciicircum",
        '_' => "underscore",
        '`' => "grave",
        '{' => "braceleft",
        '|' => "bar",
        '}' => "braceright",
        '~' => "asciitilde",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    if character.is_ascii_alphanumeric() {
        return character.to_string();
    }
    let code = character as u32;
    if (0xa0..=0xff).contains(&code) {
        format!("0x{code:08x}")
    } else {
        format!("0x{:08x}", 0x0100_0000 + code)
    }
}

/// The generated keymap: modifiers first, then keysyms as they are needed.
#[derive(Debug, Clone)]
struct Keymap {
    keysyms: Vec<String>,
    uploaded: bool,
}

const MAX_KEYS: usize = 247; // keycodes 9..=255

impl Keymap {
    fn new() -> Self {
        Self {
            keysyms: Modifier::ALL
                .iter()
                .map(|m| m.keysym().to_owned())
                .collect(),
            uploaded: false,
        }
    }

    /// The evdev keycode (XKB keycode − 8) for a keysym, adding it if needed.
    fn code(&mut self, keysym: &str) -> Result<u32> {
        if let Some(index) = self.keysyms.iter().position(|k| k == keysym) {
            return Ok(index as u32 + 1);
        }
        if self.keysyms.len() >= MAX_KEYS {
            bail!("too many distinct keys at once");
        }
        self.keysyms.push(keysym.to_owned());
        self.uploaded = false;
        Ok(self.keysyms.len() as u32)
    }

    /// The keycodes that type `text`, each run with the keymap it needs.
    /// Text with more distinct characters than fit in one keymap takes
    /// several; `fixed` forbids that, because keys of the current one are
    /// held down.
    fn runs(&self, text: &str, fixed: bool) -> Result<Vec<(Self, Vec<u32>)>> {
        let mut runs = Vec::new();
        let mut keymap = self.clone();
        let mut codes = Vec::new();
        for character in text.chars() {
            // Other control characters have no key.
            if character.is_control() && !matches!(character, '\n' | '\t') {
                continue;
            }
            let keysym = char_keysym(character);
            let code = match keymap.code(&keysym) {
                Err(_) if !fixed => {
                    let full = std::mem::replace(&mut keymap, Self::new());
                    runs.push((full, std::mem::take(&mut codes)));
                    keymap.code(&keysym)?
                }
                code => code?,
            };
            codes.push(code);
        }
        runs.push((keymap, codes));
        Ok(runs)
    }

    fn text(&self) -> String {
        let mut text =
            String::from("xkb_keymap {\nxkb_keycodes \"reca\" {\n minimum = 8;\n maximum = 255;\n");
        for index in 0..self.keysyms.len() {
            text.push_str(&format!(" <I{}> = {};\n", index + 9, index + 9));
        }
        text.push_str("};\nxkb_types \"reca\" { include \"complete\" };\n");
        text.push_str("xkb_compatibility \"reca\" { include \"complete\" };\n");
        text.push_str("xkb_symbols \"reca\" {\n");
        for (index, keysym) in self.keysyms.iter().enumerate() {
            text.push_str(&format!(" key <I{}> {{ [ {keysym} ] }};\n", index + 9));
        }
        for modifier in Modifier::ALL {
            text.push_str(&format!(
                " modifier_map {} {{ <I{}> }};\n",
                modifier.xkb_modifier(),
                modifier.slot() + 9
            ));
        }
        text.push_str("};\n};\n");
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Press,
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl Button {
    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name.trim().to_lowercase().as_str() {
            "" | "left" | "primary" => Self::Left,
            "right" | "secondary" => Self::Right,
            "middle" | "wheel" => Self::Middle,
            "back" | "side" => Self::Back,
            "forward" | "extra" => Self::Forward,
            other => bail!("unknown mouse button {other:?}"),
        })
    }

    fn code(self) -> u32 {
        match self {
            Self::Left => 0x110,
            Self::Right => 0x111,
            Self::Middle => 0x112,
            Self::Back => 0x113,
            Self::Forward => 0x114,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonAction {
    Click,
    DoubleClick,
    Down,
    Up,
}

enum Job {
    Keys {
        chords: Vec<Chord>,
        action: KeyAction,
        repeat: u32,
        hold: Duration,
    },
    Type {
        text: String,
        delay: Duration,
    },
    Move {
        x: i32,
        y: i32,
    },
    Button {
        button: Button,
        action: ButtonAction,
        modifiers: Vec<Modifier>,
    },
    Drag {
        button: Button,
        from: (i32, i32),
        to: (i32, i32),
        modifiers: Vec<Modifier>,
    },
    Scroll {
        horizontal: i32,
        vertical: i32,
    },
    ReleaseAll,
    Status,
}

/// Something is still held down: keys, modifiers or mouse buttons.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    pub keys: Vec<String>,
    pub buttons: Vec<String>,
}

/// A job, how many interruptions there had been when it was given, and where
/// its result goes.
type Submitted = (Job, u64, oneshot::Sender<Result<Held>>);

#[derive(Clone)]
pub struct VirtualInput {
    jobs: std_mpsc::Sender<Submitted>,
    interruptions: Arc<AtomicU64>,
    /// How many there had been when the request behind the jobs came in.
    known: Option<u64>,
}

impl VirtualInput {
    /// Starts the input thread. Devices are created on first use, so a
    /// missing compositor feature surfaces as a tool error, not a crash.
    pub fn spawn() -> Result<Self> {
        let (jobs, receiver) = std_mpsc::channel();
        let interruptions = Arc::new(AtomicU64::new(0));
        let seen = interruptions.clone();
        std::thread::Builder::new()
            .name("reca-input".into())
            .spawn(move || run(receiver, seen))
            .context("starting the input thread")?;
        Ok(Self {
            jobs,
            interruptions,
            known: None,
        })
    }

    /// For the jobs of one request: once interrupted, the rest of them are
    /// dropped too, so a click never follows a move that was cancelled.
    pub fn for_one_request(&self) -> Self {
        Self {
            known: Some(self.interruptions.load(Ordering::SeqCst)),
            ..self.clone()
        }
    }

    /// Stops what is being typed, held or dragged right now, and everything
    /// waiting after it. All keys and buttons are let go.
    pub fn interrupt(&self) {
        self.interruptions.fetch_add(1, Ordering::SeqCst);
    }

    async fn submit(&self, job: Job) -> Result<Held> {
        let (reply, result) = oneshot::channel();
        let known = self
            .known
            .unwrap_or_else(|| self.interruptions.load(Ordering::SeqCst));
        self.jobs
            .send((job, known, reply))
            .map_err(|_| anyhow!("the input thread stopped"))?;
        result
            .await
            .map_err(|_| anyhow!("the input thread stopped"))?
    }

    pub async fn keys(
        &self,
        chords: Vec<Chord>,
        action: KeyAction,
        repeat: u32,
        hold: Duration,
    ) -> Result<Held> {
        self.submit(Job::Keys {
            chords,
            action,
            repeat,
            hold,
        })
        .await
    }

    pub async fn type_text(&self, text: String, delay: Duration) -> Result<Held> {
        self.submit(Job::Type { text, delay }).await
    }

    pub async fn move_to(&self, x: i32, y: i32) -> Result<Held> {
        self.submit(Job::Move { x, y }).await
    }

    pub async fn button(
        &self,
        button: Button,
        action: ButtonAction,
        modifiers: Vec<Modifier>,
    ) -> Result<Held> {
        self.submit(Job::Button {
            button,
            action,
            modifiers,
        })
        .await
    }

    pub async fn drag(
        &self,
        button: Button,
        from: (i32, i32),
        to: (i32, i32),
        modifiers: Vec<Modifier>,
    ) -> Result<Held> {
        self.submit(Job::Drag {
            button,
            from,
            to,
            modifiers,
        })
        .await
    }

    pub async fn scroll(&self, horizontal: i32, vertical: i32) -> Result<Held> {
        self.submit(Job::Scroll {
            horizontal,
            vertical,
        })
        .await
    }

    pub async fn release_all(&self) -> Result<Held> {
        self.submit(Job::ReleaseAll).await
    }

    /// What is currently held down.
    pub async fn status(&self) -> Result<Held> {
        self.submit(Job::Status).await
    }
}

struct State;

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);

struct Devices {
    queue: EventQueue<State>,
    keyboard: ZwpVirtualKeyboardV1,
    pointer: ZwlrVirtualPointerV1,
    pointer_version: u32,
    keymap: Keymap,
    started: Instant,
    held_keys: BTreeSet<u32>,
    held_modifiers: BTreeSet<Modifier>,
    held_buttons: BTreeSet<Button>,
    /// Everything pressed at this moment, also in the middle of a job.
    down_keys: BTreeSet<u32>,
    down_buttons: BTreeSet<u32>,
    interruptions: Arc<AtomicU64>,
    /// How many of them the current job already knows about.
    known: u64,
}

const INTERRUPTED: &str = "stopped, because the task was cancelled";

fn run(jobs: std_mpsc::Receiver<Submitted>, interruptions: Arc<AtomicU64>) {
    let mut devices: Option<Devices> = None;
    while let Ok((job, known, reply)) = jobs.recv() {
        let interrupted = || interruptions.load(Ordering::SeqCst) != known;
        if interrupted() && !matches!(job, Job::ReleaseAll | Job::Status) {
            let _ = reply.send(Err(anyhow!(INTERRUPTED)));
            continue;
        }
        if devices.is_none() {
            match Devices::connect(interruptions.clone()) {
                Ok(connected) => devices = Some(connected),
                Err(error) => {
                    let _ = reply.send(Err(error));
                    continue;
                }
            }
        }
        let Some(active) = devices.as_mut() else {
            continue;
        };
        active.known = known;
        let result = active.execute(job).and_then(|()| active.sync());
        if result.is_err() {
            // It may have stopped halfway through a key press or a drag.
            active.release_all();
        }
        let held = active.held();
        if result.is_err() && active.sync().is_err() {
            // A broken connection is rebuilt on the next request.
            devices = None;
        }
        let _ = reply.send(result.map(|()| held));
    }
}

impl Devices {
    fn connect(interruptions: Arc<AtomicU64>) -> Result<Self> {
        let connection =
            Connection::connect_to_env().context("could not connect to the Wayland display")?;
        let (globals, queue) =
            registry_queue_init::<State>(&connection).context("reading Wayland globals")?;
        let handle = queue.handle();
        let seat: WlSeat = globals
            .bind(&handle, 1..=8, ())
            .context("the compositor has no seat")?;
        let keyboards: ZwpVirtualKeyboardManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .context("the compositor doesn't support virtual keyboards")?;
        let pointers: ZwlrVirtualPointerManagerV1 = globals
            .bind(&handle, 1..=2, ())
            .context("the compositor doesn't support virtual pointers")?;
        let pointer_version = wayland_client::Proxy::version(&pointers);
        let keyboard = keyboards.create_virtual_keyboard(&seat, &handle, ());
        let pointer = pointers.create_virtual_pointer(Some(&seat), &handle, ());
        let mut devices = Self {
            queue,
            keyboard,
            pointer,
            pointer_version,
            keymap: Keymap::new(),
            started: Instant::now(),
            held_keys: BTreeSet::new(),
            held_modifiers: BTreeSet::new(),
            held_buttons: BTreeSet::new(),
            down_keys: BTreeSet::new(),
            down_buttons: BTreeSet::new(),
            interruptions,
            known: 0,
        };
        devices.upload_keymap()?;
        devices.sync()?;
        Ok(devices)
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn sync(&mut self) -> Result<()> {
        self.queue
            .roundtrip(&mut State)
            .map(|_| ())
            .context("lost the Wayland connection")
    }

    fn upload_keymap(&mut self) -> Result<()> {
        if self.keymap.uploaded {
            return Ok(());
        }
        let mut text = self.keymap.text().into_bytes();
        text.push(0);
        let fd = memfd(&text)?;
        self.keyboard.keymap(1, fd.as_fd(), text.len() as u32);
        self.keymap.uploaded = true;
        // Let the compositor take the keymap before keys refer to it.
        self.sync()
    }

    fn held(&self) -> Held {
        let mut keys: Vec<String> = self
            .held_modifiers
            .iter()
            .map(|m| format!("{m:?}").to_lowercase())
            .collect();
        keys.extend(
            self.held_keys
                .iter()
                .filter_map(|code| self.keymap.keysyms.get(*code as usize - 1).cloned()),
        );
        Held {
            keys,
            buttons: self
                .held_buttons
                .iter()
                .map(|b| format!("{b:?}").to_lowercase())
                .collect(),
        }
    }

    fn modifier_mask(&self, extra: &[Modifier]) -> u32 {
        self.held_modifiers
            .iter()
            .chain(extra)
            .fold(0, |mask, modifier| mask | modifier.mask())
    }

    fn send_modifiers(&self, mask: u32) {
        self.keyboard.modifiers(mask, 0, 0, 0);
    }

    fn key_event(&mut self, code: u32, down: bool) {
        if down {
            self.down_keys.insert(code);
        } else {
            self.down_keys.remove(&code);
        }
        self.keyboard.key(self.time(), code, u32::from(down));
    }

    /// Presses modifiers not already held, returning the ones it pressed.
    fn press_modifiers(&mut self, modifiers: &[Modifier]) -> Vec<Modifier> {
        let mut pressed = Vec::new();
        for &modifier in modifiers {
            if self.held_modifiers.contains(&modifier) || pressed.contains(&modifier) {
                continue;
            }
            self.key_event(modifier.slot() as u32 + 1, true);
            pressed.push(modifier);
            self.send_modifiers(self.modifier_mask(&pressed));
        }
        pressed
    }

    fn release_modifiers(&mut self, pressed: &[Modifier]) {
        for (index, &modifier) in pressed.iter().enumerate().rev() {
            self.key_event(modifier.slot() as u32 + 1, false);
            self.send_modifiers(self.modifier_mask(&pressed[..index]));
        }
    }

    fn execute(&mut self, job: Job) -> Result<()> {
        match job {
            Job::Keys {
                chords,
                action,
                repeat,
                hold,
            } => self.keys(&chords, action, repeat.max(1), hold),
            Job::Type { text, delay } => self.type_text(&text, delay),
            Job::Move { x, y } => move_cursor(x, y),
            Job::Button {
                button,
                action,
                modifiers,
            } => self.button(button, action, &modifiers),
            Job::Drag {
                button,
                from,
                to,
                modifiers,
            } => self.drag(button, from, to, &modifiers),
            Job::Scroll {
                horizontal,
                vertical,
            } => {
                self.scroll(Axis::HorizontalScroll, horizontal)?;
                self.scroll(Axis::VerticalScroll, vertical)
            }
            Job::ReleaseAll => {
                self.release_all();
                Ok(())
            }
            Job::Status => Ok(()),
        }
    }

    /// The keycodes of the chords' keys, in the current keymap.
    fn codes(&mut self, chords: &[Chord]) -> Result<Vec<Option<u32>>> {
        chords
            .iter()
            .map(|chord| {
                let keysym = chord.key.as_deref();
                keysym.map(|keysym| self.keymap.code(keysym)).transpose()
            })
            .collect()
    }

    fn keys(
        &mut self,
        chords: &[Chord],
        action: KeyAction,
        repeat: u32,
        hold: Duration,
    ) -> Result<()> {
        let codes = match self.codes(chords) {
            Err(_) if self.held_keys.is_empty() => {
                // Earlier typing filled the keymap up.
                self.keymap = Keymap::new();
                self.codes(chords)?
            }
            codes => codes?,
        };
        self.upload_keymap()?;
        let tap = hold.max(Duration::from_millis(12));
        for _ in 0..repeat {
            for (chord, code) in chords.iter().zip(&codes) {
                match action {
                    KeyAction::Press => {
                        let pressed = self.press_modifiers(&chord.modifiers);
                        if let Some(code) = *code {
                            self.key_event(code, true);
                            self.flush_wait(tap)?;
                            self.key_event(code, false);
                        } else {
                            self.flush_wait(tap)?;
                        }
                        self.release_modifiers(&pressed);
                        self.flush_wait(Duration::from_millis(8))?;
                    }
                    KeyAction::Down => {
                        let pressed = self.press_modifiers(&chord.modifiers);
                        self.held_modifiers.extend(pressed);
                        if let Some(code) = *code
                            && self.held_keys.insert(code)
                        {
                            self.key_event(code, true);
                        }
                    }
                    KeyAction::Up => {
                        if let Some(code) = *code
                            && self.held_keys.remove(&code)
                        {
                            self.key_event(code, false);
                        }
                        for modifier in &chord.modifiers {
                            if self.held_modifiers.remove(modifier) {
                                self.key_event(modifier.slot() as u32 + 1, false);
                                self.send_modifiers(self.modifier_mask(&[]));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str, delay: Duration) -> Result<()> {
        for (keymap, codes) in self.keymap.runs(text, !self.held_keys.is_empty())? {
            self.keymap = keymap;
            self.upload_keymap()?;
            for code in codes {
                self.key_event(code, true);
                self.flush_wait(Duration::from_millis(2))?;
                self.key_event(code, false);
                self.flush_wait(delay)?;
            }
        }
        Ok(())
    }

    fn button(
        &mut self,
        button: Button,
        action: ButtonAction,
        modifiers: &[Modifier],
    ) -> Result<()> {
        let pressed = self.press_modifiers(modifiers);
        self.flush_wait(Duration::from_millis(10))?;
        let code = button.code();
        match action {
            ButtonAction::Click | ButtonAction::DoubleClick => {
                let clicks = if action == ButtonAction::DoubleClick {
                    2
                } else {
                    1
                };
                for _ in 0..clicks {
                    self.pointer_button(code, true);
                    self.flush_wait(Duration::from_millis(30))?;
                    self.pointer_button(code, false);
                    self.flush_wait(Duration::from_millis(60))?;
                }
            }
            ButtonAction::Down => {
                if self.held_buttons.insert(button) {
                    self.pointer_button(code, true);
                }
            }
            ButtonAction::Up => {
                if self.held_buttons.remove(&button) {
                    self.pointer_button(code, false);
                }
            }
        }
        self.release_modifiers(&pressed);
        Ok(())
    }

    fn drag(
        &mut self,
        button: Button,
        from: (i32, i32),
        to: (i32, i32),
        modifiers: &[Modifier],
    ) -> Result<()> {
        move_cursor(from.0, from.1)?;
        let pressed = self.press_modifiers(modifiers);
        self.flush_wait(Duration::from_millis(30))?;
        self.pointer_button(button.code(), true);
        self.flush_wait(Duration::from_millis(60))?;
        // Intermediate steps so applications see a real drag.
        const STEPS: i32 = 12;
        for step in 1..=STEPS {
            let x = from.0 + (to.0 - from.0) * step / STEPS;
            let y = from.1 + (to.1 - from.1) * step / STEPS;
            move_cursor(x, y)?;
            self.flush_wait(Duration::from_millis(16))?;
        }
        self.flush_wait(Duration::from_millis(60))?;
        self.pointer_button(button.code(), false);
        self.release_modifiers(&pressed);
        Ok(())
    }

    fn pointer_button(&mut self, code: u32, down: bool) {
        let state = if down {
            self.down_buttons.insert(code);
            ButtonState::Pressed
        } else {
            self.down_buttons.remove(&code);
            ButtonState::Released
        };
        self.pointer.button(self.time(), code, state);
        self.pointer.frame();
    }

    fn scroll(&self, axis: Axis, steps: i32) -> Result<()> {
        for _ in 0..steps.unsigned_abs().min(100) {
            let value = 15.0 * steps.signum() as f64;
            self.pointer.axis_source(AxisSource::Wheel);
            if self.pointer_version >= 2 {
                self.pointer
                    .axis_discrete(self.time(), axis, value, steps.signum());
            } else {
                self.pointer.axis(self.time(), axis, value);
            }
            self.pointer.frame();
            self.flush_wait(Duration::from_millis(12))?;
        }
        Ok(())
    }

    fn release_all(&mut self) {
        self.held_keys.clear();
        self.held_modifiers.clear();
        self.held_buttons.clear();
        for code in self.down_keys.clone() {
            self.key_event(code, false);
        }
        self.send_modifiers(0);
        for code in self.down_buttons.clone() {
            self.pointer_button(code, false);
        }
    }

    /// Sends what's pending and waits, unless the job is interrupted.
    fn flush_wait(&self, wait: Duration) -> Result<()> {
        self.queue.flush().context("lost the Wayland connection")?;
        let until = Instant::now() + wait;
        loop {
            if self.interruptions.load(Ordering::SeqCst) != self.known {
                bail!(INTERRUPTED);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }
}

fn memfd(bytes: &[u8]) -> Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    let name = c"reca-keymap";
    let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error()).context("creating the keymap file");
    }
    let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw) };
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes).context("writing the keymap")?;
    Ok(file.into())
}

/// Moves the cursor to desktop (global logical) coordinates through
/// Hyprland's IPC socket.
pub fn move_cursor(x: i32, y: i32) -> Result<()> {
    let reply = hyprland_request(&format!(
        "dispatch hl.dsp.cursor.move({{ x = {x}, y = {y} }})"
    ))?;
    if reply.trim() == "ok" {
        return Ok(());
    }
    // Hyprland configured with hyprlang instead of Lua.
    let legacy = hyprland_request(&format!("dispatch movecursor {x} {y}"))?;
    if legacy.trim() == "ok" {
        Ok(())
    } else {
        bail!("Hyprland could not move the cursor: {}", reply.trim())
    }
}

pub fn hyprland_request(request: &str) -> Result<String> {
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .context("this needs Hyprland (HYPRLAND_INSTANCE_SIGNATURE is not set)")?;
    let runtime = dirs::runtime_dir().context("no XDG runtime directory")?;
    let path = runtime.join("hypr").join(signature).join(".socket.sock");
    let mut stream =
        UnixStream::connect(&path).with_context(|| format!("connecting to {}", path.display()))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(request.as_bytes())?;
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply)?;
    // Window titles in it can be anything, also broken text.
    Ok(String::from_utf8_lossy(&reply).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_modifiers_and_named_keys() {
        let chord = Chord::parse("Ctrl+Shift+T").unwrap();
        assert_eq!(chord.modifiers, [Modifier::Ctrl, Modifier::Shift]);
        assert_eq!(chord.key.as_deref(), Some("t, T"));
        assert_eq!(
            Chord::parse("enter").unwrap().key.as_deref(),
            Some("Return")
        );
        assert_eq!(Chord::parse("ctrl++").unwrap().key.as_deref(), Some("plus"));
        assert_eq!(Chord::parse("+").unwrap().key.as_deref(), Some("plus"));
        assert_eq!(Chord::parse("f12").unwrap().key.as_deref(), Some("F12"));
        let alone = Chord::parse("super").unwrap();
        assert_eq!(alone.modifiers, [Modifier::Super]);
        assert_eq!(alone.key, None);
        assert!(Chord::parse("ctrl+a+b").is_err());
        for (one, other) in [("G", "shift+g"), ("Ctrl+C", "ctrl+c")] {
            assert_eq!(Chord::parse(one).unwrap(), Chord::parse(other).unwrap());
        }
        assert_eq!(Chord::parse("g").unwrap().modifiers, []);
        assert!(Chord::parse("hyperdrive").is_err());
        assert_eq!(
            Chord::parse("XF86Calculator").unwrap().key.as_deref(),
            Some("XF86Calculator")
        );
    }

    #[test]
    fn characters_map_to_keysyms() {
        assert_eq!(char_keysym('a'), "a");
        assert_eq!(char_keysym('/'), "slash");
        assert_eq!(char_keysym('é'), "0x000000e9");
        assert_eq!(char_keysym('ő'), "0x01000151");
        assert_eq!(char_keysym('😀'), "0x0101f600");
        assert_eq!(char_keysym('\n'), "Return");
    }

    #[test]
    fn keymap_assigns_stable_codes_after_modifiers() {
        let mut keymap = Keymap::new();
        assert_eq!(keymap.code("Shift_L").unwrap(), 1);
        assert_eq!(keymap.code("a").unwrap(), 6);
        assert_eq!(keymap.code("b").unwrap(), 7);
        assert_eq!(keymap.code("a").unwrap(), 6);
        let text = keymap.text();
        assert!(text.contains("key <I14> { [ a ] };"));
        assert!(text.contains("modifier_map Mod4 { <I12> };"));
    }

    #[test]
    fn text_with_many_characters_takes_several_keymaps() {
        // 700 different characters, then one from the beginning again.
        let mut text: String = ('\u{4e00}'..).take(700).collect();
        text.push_str("a\u{4e00}\u{7}\r\n");
        let mut keymap = Keymap::new();
        keymap.code("b").unwrap();
        let runs = keymap.runs(&text, false).unwrap();
        assert_eq!(runs.len(), 3);
        let typed: Vec<&str> = runs
            .iter()
            .flat_map(|(keymap, codes)| {
                assert!(keymap.keysyms.len() <= MAX_KEYS);
                codes
                    .iter()
                    .map(|code| keymap.keysyms[*code as usize - 1].as_str())
            })
            .collect();
        let expected: Vec<String> = text
            .chars()
            .filter(|c| !matches!(c, '\u{7}' | '\r'))
            .map(char_keysym)
            .collect();
        assert_eq!(typed, expected);
        // Held keys belong to the current keymap.
        assert!(keymap.runs(&text, true).is_err());
        assert_eq!(keymap.runs("bab", true).unwrap()[0].1, [6, 7, 6]);
    }
}
