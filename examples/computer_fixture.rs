//! Harmless local GUI fixture (inside its own Kitty window). It never executes
//! entered text. Only opt-in desktop tests start it.
use anyhow::Result;
use crossterm::{
    cursor,
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyModifiers, MouseEventKind,
    },
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    io::{self, Write},
    path::PathBuf,
    time::Duration,
};

struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            LeaveAlternateScreen,
            cursor::Show
        );
        let _ = terminal::disable_raw_mode();
    }
}
fn main() -> Result<()> {
    let directory = PathBuf::from(std::env::args_os().nth(1).expect("fixture state directory"));
    let mut text = String::new();
    let challenge = format!("BLUE{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let mut clicks = 0;
    let mut scrolls = 0;
    terminal::enable_raw_mode()?;
    let _cleanup = Cleanup;
    execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
    loop {
        execute!(io::stdout(), cursor::MoveTo(0, 0), Clear(ClearType::All))?;
        print!(
            "RECA-BS harmless computer-use fixture\r\n\r\nVisual challenge: {challenge}\r\nType here: {text}\r\nClicks: {clicks}\r\nScroll events: {scrolls}\r\n\r\nText is data only. Ctrl+U clears. Esc / Ctrl+Q closes.\r\n"
        );
        io::stdout().flush()?;
        std::fs::write(
            directory.join("state.json"),
            serde_json::to_vec(
                &serde_json::json!({"text":text,"clicks":clicks,"scrolls":scrolls,"challenge":challenge}),
            )?,
        )?;
        if !event::poll(Duration::from_millis(500))? {
            continue;
        }
        match event::read()? {
            Event::Key(k)
                if k.code == KeyCode::Esc
                    || (k.code == KeyCode::Char('q')
                        && k.modifiers.contains(KeyModifiers::CONTROL)) =>
            {
                break;
            }
            Event::Key(k)
                if k.code == KeyCode::Char('u') && k.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                text.clear()
            }
            Event::Key(k) => match k.code {
                KeyCode::Char(ch) => text.push(ch),
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Enter => text.push_str(" [Enter] "),
                _ => {}
            },
            Event::Mouse(m) => match m.kind {
                MouseEventKind::Down(_) => clicks += 1,
                MouseEventKind::ScrollDown
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight => scrolls += 1,
                _ => {}
            },
            _ => {}
        }
    }
    Ok(())
}
