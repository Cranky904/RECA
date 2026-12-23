//! Push-to-talk from raw evdev keyboard events, so it works regardless of the
//! focused window and never steals the key from other applications. Reading
//! `/dev/input` requires membership in the `input` group.

use crate::config::{self, Hotkey};
use anyhow::{Result, bail};
use evdev::{EventSummary, KeyCode};
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The trigger went down: start recording.
    Start,
    /// Finish the recording and use it. `double_tap` means the press that
    /// ended a hands-free recording came right after the tap that started it.
    Stop { double_tap: bool },
    /// A quick tap: keep recording hands-free until the next press.
    Latch,
    /// The trigger was used as a modifier: throw the recording away.
    Cancel,
}

struct Logic {
    keys: Vec<KeyCode>,
    tap_to_latch: bool,
    tap: Duration,
    double_tap: Duration,
    held: HashSet<u16>,
    holding: bool,
    ignore_release: bool,
    pressed_at: Instant,
    last_tap: Option<Instant>,
}

impl Logic {
    fn new(config: &Hotkey) -> Result<Self> {
        Ok(Self {
            keys: config::parse_keys(&config.keys)?,
            tap_to_latch: config.tap_to_latch,
            tap: Duration::from_millis(config.tap_ms),
            double_tap: Duration::from_millis(config.double_tap_ms),
            held: HashSet::new(),
            holding: false,
            ignore_release: false,
            pressed_at: Instant::now(),
            last_tap: None,
        })
    }

    fn trigger(&self) -> KeyCode {
        *self.keys.last().expect("validated: at least one key")
    }

    fn is_chord_key(&self, code: u16) -> bool {
        self.keys.iter().any(|key| key.code() == code)
    }

    fn chord_held(&self) -> bool {
        self.keys.iter().all(|key| self.held.contains(&key.code()))
    }

    /// `value`: 1 press, 0 release (autorepeat is filtered out by the caller).
    fn handle(
        &mut self,
        code: u16,
        pressed: bool,
        recording: bool,
        now: Instant,
    ) -> Option<Action> {
        if pressed {
            self.held.insert(code);
        } else {
            self.held.remove(&code);
        }

        if code == self.trigger().code() {
            return if pressed {
                self.trigger_pressed(recording, now)
            } else {
                self.trigger_released(now)
            };
        }

        // Another keyboard key while holding: the trigger is being used as a
        // modifier (e.g. Ctrl+C), not for talking. Mouse buttons don't count.
        if pressed && self.holding && !self.is_chord_key(code) && code < 0x100 {
            self.holding = false;
            self.ignore_release = true;
            return Some(Action::Cancel);
        }
        None
    }

    fn trigger_pressed(&mut self, recording: bool, now: Instant) -> Option<Action> {
        if !self.chord_held() {
            return None;
        }
        if recording {
            // Hands-free recording: this press ends it.
            self.holding = false;
            self.ignore_release = true;
            let double_tap = self
                .last_tap
                .take()
                .is_some_and(|tap| now.duration_since(tap) <= self.double_tap);
            return Some(Action::Stop { double_tap });
        }
        self.holding = true;
        self.ignore_release = false;
        self.pressed_at = now;
        Some(Action::Start)
    }

    fn trigger_released(&mut self, now: Instant) -> Option<Action> {
        if std::mem::take(&mut self.ignore_release) || !self.holding {
            return None;
        }
        self.holding = false;
        if self.tap_to_latch && now.duration_since(self.pressed_at) < self.tap {
            self.last_tap = Some(now);
            Some(Action::Latch)
        } else {
            self.last_tap = None;
            Some(Action::Stop { double_tap: false })
        }
    }
}

/// Watches every keyboard for the configured chord. `recording` tells the
/// listener whether a hands-free recording is running (a press then ends it).
pub async fn listen(
    mut config: watch::Receiver<Hotkey>,
    recording: Arc<AtomicBool>,
    actions: mpsc::UnboundedSender<Action>,
) -> Result<()> {
    let mut logic = Logic::new(&config.borrow_and_update())?;
    let (events_tx, mut events) = mpsc::unbounded_channel::<(u16, i32)>();
    let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
    let mut useless = Useless::default();

    let denied = scan(&logic, &open, &mut useless, &events_tx);
    if open.lock().map(|set| set.is_empty()).unwrap_or(true) {
        if denied > 0 {
            bail!("no permission to read /dev/input (is your user in the 'input' group?)");
        }
        eprintln!("reca: no keyboard has the hotkey yet; waiting for one");
    }

    let mut rescan = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            Some((code, value)) = events.recv() => {
                if value == 2 {
                    continue; // autorepeat
                }
                let now = Instant::now();
                if let Some(action) = logic.handle(code, value == 1, recording.load(Ordering::SeqCst), now) {
                    let _ = actions.send(action);
                }
            }
            changed = config.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                let new = config.borrow_and_update().clone();
                match Logic::new(&new) {
                    Ok(mut updated) => {
                        updated.held = std::mem::take(&mut logic.held);
                        logic = updated;
                        eprintln!("reca: hotkey is now {}", new.keys.join(" + "));
                        // Devices that lack the new trigger key were skipped before.
                        useless.0.clear();
                        scan(&logic, &open, &mut useless, &events_tx);
                    }
                    Err(error) => eprintln!("reca: ignoring hotkey change: {error:#}"),
                }
            }
            _ = rescan.tick() => {
                scan(&logic, &open, &mut useless, &events_tx);
            }
        }
    }
}

/// Devices that can't be used, by the inode and change time of their file.
/// Opening a device and asking what it is wakes the hardware's driver, too
/// much to do for every mouse and button every two seconds. Plugging one in
/// again or changing its permissions gives another inode or time.
#[derive(Default)]
struct Useless(HashMap<PathBuf, (u64, i64, i64)>);

impl Useless {
    fn stamp(path: &Path) -> Option<(u64, i64, i64)> {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.ino(), meta.ctime(), meta.ctime_nsec()))
    }

    fn contains(&self, path: &Path) -> bool {
        let known = self.0.get(path);
        known.is_some() && known == Self::stamp(path).as_ref()
    }

    fn insert(&mut self, path: PathBuf) {
        if let Some(stamp) = Self::stamp(&path) {
            self.0.insert(path, stamp);
        }
    }
}

/// Opens every input device that has the trigger key and isn't open yet.
/// Returns how many devices we were denied access to.
fn scan(
    logic: &Logic,
    open: &Arc<Mutex<HashSet<PathBuf>>>,
    useless: &mut Useless,
    events: &mpsc::UnboundedSender<(u16, i32)>,
) -> usize {
    let mut denied = 0;
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_event = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("event"));
        if !is_event
            || open.lock().map(|set| set.contains(&path)).unwrap_or(true)
            || useless.contains(&path)
        {
            continue;
        }
        let device = match evdev::Device::open(&path) {
            Ok(device) => device,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::PermissionDenied {
                    denied += 1;
                    useless.insert(path);
                }
                continue;
            }
        };
        let has_trigger = device
            .supported_keys()
            .is_some_and(|keys| keys.contains(logic.trigger()));
        if !has_trigger {
            useless.insert(path);
            continue;
        }
        let Ok(mut stream) = device.into_event_stream() else {
            continue;
        };
        if let Ok(mut set) = open.lock() {
            set.insert(path.clone());
        }
        let events = events.clone();
        let open = open.clone();
        tokio::spawn(async move {
            let mut down = HashSet::new();
            while let Ok(event) = stream.next_event().await {
                if let EventSummary::Key(_, key, value) = event.destructure() {
                    if value == 0 {
                        down.remove(&key.code());
                    } else {
                        down.insert(key.code());
                    }
                    if events.send((key.code(), value)).is_err() {
                        break;
                    }
                }
            }
            // Unplugged (or the daemon is shutting down). Nobody can let go
            // of its keys any more.
            for code in down {
                let _ = events.send((code, 0));
            }
            if let Ok(mut set) = open.lock() {
                set.remove(&path);
            }
        });
    }
    denied
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: u16 = 97; // KEY_RIGHTCTRL
    const C: u16 = 46; // KEY_C

    fn logic() -> Logic {
        Logic::new(&Hotkey::default()).unwrap()
    }

    #[test]
    fn hold_and_release_records() {
        let mut logic = logic();
        let t = Instant::now();
        assert_eq!(logic.handle(CTRL, true, false, t), Some(Action::Start));
        let later = t + Duration::from_millis(800);
        assert_eq!(
            logic.handle(CTRL, false, true, later),
            Some(Action::Stop { double_tap: false })
        );
    }

    #[test]
    fn modifier_use_cancels() {
        let mut logic = logic();
        let t = Instant::now();
        logic.handle(CTRL, true, false, t);
        assert_eq!(logic.handle(C, true, true, t), Some(Action::Cancel));
        assert_eq!(logic.handle(CTRL, false, false, t), None);
    }

    #[test]
    fn tap_latches_and_next_press_stops() {
        let mut logic = logic();
        let t = Instant::now();
        logic.handle(CTRL, true, false, t);
        assert_eq!(
            logic.handle(CTRL, false, true, t + Duration::from_millis(100)),
            Some(Action::Latch)
        );
        assert_eq!(
            logic.handle(CTRL, true, true, t + Duration::from_secs(5)),
            Some(Action::Stop { double_tap: false })
        );
        assert_eq!(
            logic.handle(CTRL, false, false, t + Duration::from_secs(6)),
            None
        );
    }

    #[test]
    fn quick_second_tap_is_a_double_tap() {
        let mut logic = logic();
        let t = Instant::now();
        logic.handle(CTRL, true, false, t);
        logic.handle(CTRL, false, true, t + Duration::from_millis(90));
        assert_eq!(
            logic.handle(CTRL, true, true, t + Duration::from_millis(250)),
            Some(Action::Stop { double_tap: true })
        );
    }

    #[test]
    fn useless_devices_are_looked_at_again_when_they_change() {
        let path = std::env::temp_dir().join(format!("reca-event-{}", std::process::id()));
        std::fs::write(&path, "").unwrap();
        let mut useless = Useless::default();
        assert!(!useless.contains(&path));
        useless.insert(path.clone());
        assert!(useless.contains(&path));
        // Another device under the same name.
        let other = path.with_extension("new");
        std::fs::write(&other, "").unwrap();
        std::fs::rename(&other, &path).unwrap();
        assert!(!useless.contains(&path));
        std::fs::remove_file(&path).unwrap();
        assert!(!useless.contains(&path));
    }
}
