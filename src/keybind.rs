use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    NewConversation,
    ConversationPicker,
    PreviousConversation,
    NextConversation,
    Settings,
    ModelPicker,
    PresetPicker,
    ToggleTools,
    CycleReasoning,
    ToggleReasoning,
    ToggleSearch,
    ToggleWorkMode,
    #[serde(rename = "open_study_mode")]
    LegacyStudyShortcut,
    ToggleChecklist,
    ManageChecklist,
    AttachFile,
    PasteImage,
    RemoveAttachment,
    JumpToBottom,
    CancelGeneration,
    SubmitMessage,
    InsertNewline,
    CopyCode,
    CloseBack,
    Retry,
    EditMessage,
    Help,
    Quit,
}

impl Action {
    pub const ALL: [Self; 27] = [
        Self::NewConversation,
        Self::ConversationPicker,
        Self::PreviousConversation,
        Self::NextConversation,
        Self::Settings,
        Self::ModelPicker,
        Self::PresetPicker,
        Self::ToggleTools,
        Self::CycleReasoning,
        Self::ToggleReasoning,
        Self::ToggleSearch,
        Self::ToggleWorkMode,
        Self::ToggleChecklist,
        Self::ManageChecklist,
        Self::AttachFile,
        Self::PasteImage,
        Self::RemoveAttachment,
        Self::JumpToBottom,
        Self::CancelGeneration,
        Self::SubmitMessage,
        Self::InsertNewline,
        Self::CopyCode,
        Self::CloseBack,
        Self::Retry,
        Self::EditMessage,
        Self::Help,
        Self::Quit,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::NewConversation => "New conversation",
            Self::ConversationPicker => "Toggle conversation sidebar",
            Self::PreviousConversation => "Previous conversation",
            Self::NextConversation => "Next conversation",
            Self::Settings => "Settings",
            Self::ModelPicker => "Model picker / cancel",
            Self::PresetPicker => "Preset picker",
            Self::ToggleTools => "Show/hide Work activity",
            Self::CycleReasoning => "Cycle reasoning effort",
            Self::ToggleReasoning => "Show/hide reasoning",
            Self::ToggleSearch => "Toggle web search",
            Self::ToggleWorkMode => "Toggle Work mode",
            Self::LegacyStudyShortcut => "Removed shortcut",
            Self::ToggleChecklist => "Collapse Work checklist",
            Self::ManageChecklist => "Manage Work checklist",
            Self::AttachFile => "Attach file",
            Self::PasteImage => "Paste clipboard image",
            Self::RemoveAttachment => "Remove attachment",
            Self::JumpToBottom => "Jump to bottom",
            Self::CancelGeneration => "Cancel generation",
            Self::SubmitMessage => "Submit message",
            Self::InsertNewline => "Insert newline",
            Self::CopyCode => "Code block actions / copy",
            Self::CloseBack => "Close / back",
            Self::Retry => "Retry response",
            Self::EditMessage => "Edit failed message",
            Self::Help => "Shortcut help",
            Self::Quit => "Quit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Backspace,
    Delete,
    F(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub key: Key,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
}
impl Binding {
    pub fn new(key: Key, ctrl: bool, alt: bool, shift: bool) -> Self {
        Self {
            key,
            ctrl,
            alt,
            shift,
        }
    }
    pub fn from_event(event: KeyEvent) -> Option<Self> {
        let key = match event.code {
            KeyCode::Char(c) => Key::Char(c.to_ascii_lowercase()),
            KeyCode::Enter => Key::Enter,
            KeyCode::Esc => Key::Esc,
            KeyCode::Tab => Key::Tab,
            KeyCode::BackTab => Key::BackTab,
            KeyCode::Up => Key::Up,
            KeyCode::Down => Key::Down,
            KeyCode::Left => Key::Left,
            KeyCode::Right => Key::Right,
            KeyCode::Home => Key::Home,
            KeyCode::End => Key::End,
            KeyCode::PageUp => Key::PageUp,
            KeyCode::PageDown => Key::PageDown,
            KeyCode::Backspace => Key::Backspace,
            KeyCode::Delete => Key::Delete,
            KeyCode::F(n) => Key::F(n),
            _ => return None,
        };
        Some(Self::new(
            key,
            event.modifiers.contains(KeyModifiers::CONTROL),
            event.modifiers.contains(KeyModifiers::ALT),
            event.modifiers.contains(KeyModifiers::SHIFT),
        ))
    }
    pub fn matches(&self, event: KeyEvent) -> bool {
        Self::from_event(event).as_ref() == Some(self)
    }
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        parts.push(match self.key {
            Key::Char(' ') => "Space".into(),
            Key::Char(c) => c.to_ascii_uppercase().to_string(),
            Key::Enter => "Enter".into(),
            Key::Esc => "Esc".into(),
            Key::Tab => "Tab".into(),
            Key::BackTab => "BackTab".into(),
            Key::Up => "↑".into(),
            Key::Down => "↓".into(),
            Key::Left => "←".into(),
            Key::Right => "→".into(),
            Key::Home => "Home".into(),
            Key::End => "End".into(),
            Key::PageUp => "PageUp".into(),
            Key::PageDown => "PageDown".into(),
            Key::Backspace => "Backspace".into(),
            Key::Delete => "Delete".into(),
            Key::F(n) => format!("F{n}"),
        });
        parts.join("+")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Keybinds {
    pub bindings: BTreeMap<Action, Binding>,
    #[serde(default)]
    pub alternates: BTreeMap<Action, Vec<Binding>>,
}
impl Default for Keybinds {
    fn default() -> Self {
        use Action::*;
        use Key::*;
        let mut bindings = BTreeMap::new();
        for (action, binding) in [
            (NewConversation, Binding::new(Char('n'), true, false, false)),
            (ConversationPicker, Binding::new(Tab, false, false, false)),
            (PreviousConversation, Binding::new(Up, false, true, false)),
            (NextConversation, Binding::new(Down, false, true, false)),
            (Settings, Binding::new(Char('s'), true, false, false)),
            (ModelPicker, Binding::new(Char('c'), true, false, false)),
            (PresetPicker, Binding::new(Char('m'), true, false, false)),
            (ToggleTools, Binding::new(Char('t'), true, false, false)),
            (CycleReasoning, Binding::new(Char('g'), true, false, false)),
            (ToggleReasoning, Binding::new(Char('h'), true, false, false)),
            (ToggleSearch, Binding::new(Char('f'), true, false, false)),
            (ToggleWorkMode, Binding::new(Char('w'), true, false, false)),
            (ToggleChecklist, Binding::new(Char('l'), true, false, false)),
            (ManageChecklist, Binding::new(Char('l'), true, false, true)),
            (AttachFile, Binding::new(Char('a'), true, false, false)),
            (PasteImage, Binding::new(Char('v'), true, false, false)),
            (
                RemoveAttachment,
                Binding::new(Char('d'), true, false, false),
            ),
            (JumpToBottom, Binding::new(End, true, false, false)),
            (CancelGeneration, Binding::new(Esc, false, false, false)),
            (SubmitMessage, Binding::new(Enter, false, false, false)),
            (InsertNewline, Binding::new(Enter, false, true, false)),
            (CopyCode, Binding::new(Char('b'), true, false, false)),
            (CloseBack, Binding::new(Esc, false, false, false)),
            (Retry, Binding::new(Char('r'), true, false, false)),
            (EditMessage, Binding::new(Char('e'), true, false, false)),
            (Help, Binding::new(Char('/'), true, false, false)),
            (Quit, Binding::new(Char('q'), true, false, false)),
        ] {
            bindings.insert(action, binding);
        }
        let mut alternates = BTreeMap::new();
        alternates.insert(InsertNewline, vec![Binding::new(Enter, false, false, true)]);
        alternates.insert(Help, vec![Binding::new(F(1), false, false, false)]);
        Self {
            bindings,
            alternates,
        }
    }
}
impl Keybinds {
    pub fn binding(&self, action: Action) -> &Binding {
        self.bindings.get(&action).unwrap_or_else(|| {
            Keybinds::defaults()
                .bindings
                .get(&action)
                .expect("all actions have defaults")
        })
    }
    fn defaults() -> &'static Self {
        static DEFAULTS: std::sync::OnceLock<Keybinds> = std::sync::OnceLock::new();
        DEFAULTS.get_or_init(Self::default)
    }
    pub fn action_for(&self, event: KeyEvent) -> Option<Action> {
        Action::ALL
            .into_iter()
            .find(|action| self.matches(*action, event))
    }
    pub fn matches(&self, action: Action, event: KeyEvent) -> bool {
        self.binding(action).matches(event)
            || self
                .alternates
                .get(&action)
                .is_some_and(|items| items.iter().any(|binding| binding.matches(event)))
    }
    pub fn label(&self, action: Action) -> String {
        std::iter::once(self.binding(action))
            .chain(self.alternates.get(&action).into_iter().flatten())
            .map(Binding::label)
            .collect::<Vec<_>>()
            .join(" / ")
    }
    pub fn conflict(&self, action: Action, binding: &Binding) -> Option<Action> {
        Action::ALL.into_iter().find(|other| {
            *other != action
                && !matches!(
                    (action, *other),
                    (Action::CancelGeneration, Action::CloseBack)
                        | (Action::CloseBack, Action::CancelGeneration)
                )
                && (self.binding(*other) == binding
                    || self
                        .alternates
                        .get(other)
                        .is_some_and(|items| items.contains(binding)))
        })
    }
    pub fn set(&mut self, action: Action, binding: Binding) {
        self.bindings.insert(action, binding);
        self.alternates.remove(&action);
    }
    pub fn reset(&mut self, action: Action) {
        self.bindings
            .insert(action, Self::defaults().binding(action).clone());
        if let Some(alternates) = Self::defaults().alternates.get(&action) {
            self.alternates.insert(action, alternates.clone());
        } else {
            self.alternates.remove(&action);
        }
    }
    pub fn reset_all(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_have_no_conflicts() {
        let binds = Keybinds::default();
        for action in Action::ALL {
            assert!(binds.conflict(action, binds.binding(action)).is_none());
        }
    }
    #[test]
    fn binding_round_trips_and_matches() {
        let binding = Binding::new(Key::Char('x'), true, true, false);
        let encoded = serde_json::to_string(&binding).unwrap();
        assert_eq!(serde_json::from_str::<Binding>(&encoded).unwrap(), binding);
        assert!(binding.matches(KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )));
    }
}
