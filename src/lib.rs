mod animation;
mod app;
pub mod bs;
mod codex;
mod computer;
mod debug_log;
mod event;
mod i18n;
mod icons;
mod image_render;
mod keybind;
mod markdown;
mod memory;
mod memory_extraction;
mod memory_retrieval;
mod notification;
mod openrouter;
mod persistence;
mod provider;
mod recall;
mod secrets;
mod theme;
mod tools;
mod ui;
pub mod web;

use std::{io, panic};

use anyhow::Result;
use crossterm::{
    cursor::SetCursorStyle,
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
        enable_raw_mode,
    },
};
use ratatui::{Terminal, backend::CrosstermBackend};

pub async fn run_reca() -> Result<()> {
    install_panic_hook();
    enable_raw_mode()?;
    let setup = execute!(
        io::stdout(),
        EnterAlternateScreen,
        Clear(ClearType::All),
        EnableMouseCapture,
        EnableBracketedPaste,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES),
        SetCursorStyle::SteadyBar,
        crossterm::terminal::SetTitle("RECA")
    );
    if let Err(error) = setup {
        let _ = restore_terminal();
        return Err(error.into());
    }

    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = match Terminal::new(backend) {
        Ok(terminal) => terminal,
        Err(error) => {
            let _ = restore_terminal();
            return Err(error.into());
        }
    };
    // The alternate screen was cleared above. `Terminal::clear` additionally
    // queries the cursor position, which costs seconds on terminals that do not
    // answer device-status reports and is unnecessary for a fullscreen redraw.
    let app = app::App::load().unwrap_or_else(|error| {
        let mut app = app::App::default();
        app.flash(format!("Could not load saved data: {error}"));
        app
    });
    let result = event::run(&mut terminal, app).await;
    let restore_result = restore_terminal();
    result.and(restore_result)
}

fn restore_terminal() -> Result<()> {
    disable_raw_mode()?;
    execute!(
        io::stdout(),
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste,
        DisableMouseCapture,
        SetCursorStyle::DefaultUserShape,
        LeaveAlternateScreen
    )?;
    Ok(())
}

fn install_panic_hook() {
    let original = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal();
        original(info);
    }));
}
