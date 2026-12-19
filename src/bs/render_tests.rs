//! Exercise the real renderer through a VT terminal, including cursor movement
//! and cell colors, rather than comparing strings with ANSI stripped off.
use super::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>, Arc<Mutex<Vec<Vec<u8>>>>);
impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        self.1.lock().unwrap().push(bytes.to_vec());
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Capture {
    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
    fn text(&self) -> String {
        String::from_utf8(self.bytes()).unwrap()
    }
    fn terminal(&self) -> vt100::Parser {
        let mut terminal = vt100::Parser::new(100, 100, 100);
        terminal.process(&self.bytes());
        terminal
    }
}
fn renderer(palette: Palette, mode: Mode) -> (Renderer, Capture) {
    let capture = Capture::default();
    let renderer = Renderer {
        mode,
        tty: false,
        palette,
        raw: false,
        tools: 0,
        debug: false,
        prompt: "\x1b[34m~/Development/test\x1b[0m\n❯ ".into(),
        icons: presentation::DEFAULT_ICONS.into(),
        shell: "fish".into(),
        theme: "gruvbox".into(),
        started: Instant::now(),
        active_drawn: false,
        active_size: (0, 0),
        active_icon_column: 0,
        active_icon_frame: String::new(),
        dialogue_shown: false,
        stopped: false,
        awaiting_approval: false,
        editor: None,
        output: Box::new(capture.clone()),
        size_override: Some((100, 100)),
        printed: false,
        startup_gap_pending: false,
        newlines: 0,
        stream_open: false,
        pending_escape: String::new(),
        pending_notices: Vec::new(),
        context: super::super::stats::Tracker::default(),
    };
    (renderer, capture)
}
fn usage(tokens: u64) -> Event {
    Event::ContextUsage(super::super::stats::Usage {
        input_tokens: tokens,
        limit: Some(100),
        provider_limit: true,
    })
}

#[test]
fn desktop_approvals_pause_animation_and_survive_final_only_mode() {
    let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
    r.event(Event::Action("inspect window fixture".into()))
        .unwrap();
    r.event(Event::Permission("Allow this exact action? [y/N]".into()))
        .unwrap();
    assert!(r.awaiting_approval);
    assert!(!r.stopped);
    r.event(Event::PermissionResolved).unwrap();
    assert!(!r.awaiting_approval);
    r.event(Event::Action("click 100 200".into())).unwrap();
    assert!(
        capture
            .terminal()
            .screen()
            .contents()
            .contains("click 100 200")
    );
    let (mut final_only, capture) = renderer(Palette::None, Mode::Final);
    final_only.event(Event::Action("hidden".into())).unwrap();
    final_only
        .event(Event::Permission("Approve input [y/N]".into()))
        .unwrap();
    assert!(
        capture
            .terminal()
            .screen()
            .contents()
            .contains("Approve input")
    );
    assert!(!capture.terminal().screen().contents().contains("hidden"));
}
fn assert_cell_color(screen: &vt100::Screen, text: &str, color: vt100::Color) {
    let row = screen
        .contents()
        .lines()
        .position(|line| line.contains(text))
        .unwrap();
    let line = screen.contents().lines().nth(row).unwrap().to_owned();
    let column = UnicodeWidthStr::width(&line[..line.find(text).unwrap()]);
    assert_eq!(
        screen.cell(row as u16, column as u16).unwrap().fgcolor(),
        color
    );
}

#[test]
fn golden_successive_interactions_and_split_streams() {
    let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
    r.event(Event::Command("/run/current-system/sw/bin/bash -c \"export PATH='/nix/store/a/bin:/nix/store/b/bin':$PATH; cargo test\"".into())).unwrap();
    for chunk in [
        "running 2 ",
        "tests\n",
        "\x1b[3",
        "2mtest árvíz 👩‍💻 ... ",
        "ok\x1b[0m\n\n",
        "test result: ok",
    ] {
        r.event(Event::Output(chunk.into())).unwrap();
        r.active_prompt().unwrap(); // Must not insert a footer inside stdout.
    }
    r.event(Event::Progress("✓ Command completed".into()))
        .unwrap();
    r.event(Event::Command("rg --files".into())).unwrap();
    r.event(Event::Output("src/main".into())).unwrap();
    r.event(Event::Output(".rs\n".into())).unwrap();
    r.event(Event::Message("implemented this and that".into()))
        .unwrap();
    let terminal = capture.terminal();
    assert_eq!(
        terminal.screen().contents().trim_end(),
        include_str!("../../tests/fixtures/renderer-interactions.txt").trim_end()
    );
    assert_cell_color(terminal.screen(), "❯", vt100::Color::Idx(2));
    assert_cell_color(terminal.screen(), "~/Development", vt100::Color::Idx(4));
    assert_cell_color(terminal.screen(), "test árvíz", vt100::Color::Idx(2));
    assert_cell_color(terminal.screen(), "src/main.rs", vt100::Color::Default);
    assert_cell_color(terminal.screen(), "fish: Unknown", vt100::Color::Idx(7));
    assert!(!capture.text().contains("Command completed"));
    assert!(!capture.text().contains("/nix/store/"));
}

#[test]
fn first_interaction_has_one_gap_after_invoking_shell_command() {
    for animate_first in [false, true] {
        let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
        capture
            .clone()
            .write_all("real-shell-directory\r\n❯ reca-bs -c inspect\r\n".as_bytes())
            .unwrap();
        r.startup_gap_pending = true;
        if animate_first {
            r.active_prompt().unwrap();
            r.active_prompt().unwrap();
        }
        r.event(Event::Message("I'll inspect it".into())).unwrap();
        r.event(Event::Action("inspect file main.rs".into()))
            .unwrap();
        let terminal = capture.terminal();
        let text = terminal.screen().contents();
        assert!(
            text.contains("❯ reca-bs -c inspect\n\n~/Development/test"),
            "{text}"
        );
        assert!(!text.contains("\n\n\n"), "{text}");
        assert!(text.contains("fish: Unknown command: I'll\n\n~/Development/test"));
        assert!(!r.startup_gap_pending);
    }
}

#[test]
fn animated_frames_are_one_icon_only_write_without_erase_or_scroll() {
    let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
    r.prompt = "\x1b[34m~/界/e\u{301}\x1b[0m via \x1b[31m🦀 v1\x1b[0m\n❯ ".into();
    r.started = Instant::now() - Duration::from_millis(300);
    r.active_prompt().unwrap();
    let mut terminal = capture.terminal();
    let contents = terminal.screen().contents();
    let cursor = terminal.screen().cursor_position();
    for elapsed in [450, 600, 750, 900, 1050] {
        let writes = capture.1.lock().unwrap().len();
        r.started = Instant::now() - Duration::from_millis(elapsed);
        r.active_prompt().unwrap();
        let frames = capture.1.lock().unwrap();
        assert_eq!(frames.len(), writes + 1);
        let frame = String::from_utf8(frames[writes].clone()).unwrap();
        assert_eq!(safe_text(&frame), presentation::DEFAULT_ICONS);
        assert!(!frame.contains("[2K") && !frame.contains('\n'));
        terminal.process(frame.as_bytes());
        assert_eq!(terminal.screen().contents(), contents);
        assert_eq!(terminal.screen().cursor_position(), cursor);
        assert_cell_color(terminal.screen(), "~/界", vt100::Color::Idx(4));
        assert_cell_color(terminal.screen(), "via", vt100::Color::Default);
        assert_cell_color(terminal.screen(), "❯", vt100::Color::Idx(2));
    }
    r.clear().unwrap();
    assert!(!capture.terminal().screen().contents().contains('❯'));
}

#[test]
fn inactive_or_colorless_icons_do_not_redraw_and_cancellation_stays_stopped() {
    for (palette, icons) in [
        (Palette::None, presentation::DEFAULT_ICONS),
        (Palette::Truecolor, ""),
    ] {
        let (mut r, capture) = renderer(palette, Mode::Theater);
        r.icons = icons.into();
        r.active_prompt().unwrap();
        let count = capture.bytes().len();
        r.started = Instant::now() - Duration::from_millis(900);
        r.active_prompt().unwrap();
        assert_eq!(capture.bytes().len(), count);
        r.event(Event::Stopped("Cancelling".into())).unwrap();
        let count = capture.bytes().len();
        r.active_prompt().unwrap();
        assert_eq!(capture.bytes().len(), count);
    }
}

#[test]
fn starship_module_colors_and_fish_highlighting_survive_in_scrollback() {
    let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
    r.prompt = format!(
        "\x1b[1;34m…/RECA\x1b[0m on  main [!?] is \x1b[1;38;5;208m📦 v1.0.0\x1b[0m via \x1b[1;31m🦀 v1.98.1\x1b[0m {}\n❯ ",
        presentation::DEFAULT_ICONS
    );
    r.event(Event::Command("cargo check --offline".into()))
        .unwrap();
    r.event(Event::Output("Finished\n".into())).unwrap();
    r.event(Event::Progress("✓ Command completed".into()))
        .unwrap();
    r.event(Event::Message("Added the requested changes".into()))
        .unwrap();
    r.active_prompt().unwrap();
    let terminal = capture.terminal();
    let screen = terminal.screen();
    assert_cell_color(screen, "…/RECA", vt100::Color::Idx(4));
    assert_cell_color(screen, "via", vt100::Color::Default);
    assert_cell_color(screen, "on  main", vt100::Color::Default);
    assert_cell_color(screen, "📦 v1.0.0", vt100::Color::Idx(208));
    assert_cell_color(screen, "🦀 v1.98.1", vt100::Color::Idx(1));
    assert_cell_color(screen, "cargo", vt100::Color::Idx(7));
    assert_cell_color(screen, "check --offline", vt100::Color::Idx(6));
    assert_cell_color(screen, "--offline", vt100::Color::Idx(6));
    assert_cell_color(screen, "Added", vt100::Color::Idx(1));
    assert_cell_color(screen, "the requested", vt100::Color::Idx(6));
    assert_cell_color(screen, "fish: Unknown", vt100::Color::Idx(7));
    assert_cell_color(screen, "❯", vt100::Color::Idx(2));
    assert_cell_color(screen, "󰣏", vt100::Color::Idx(4));
    assert_eq!(
        screen
            .contents()
            .matches(presentation::DEFAULT_ICONS)
            .count(),
        3
    );
    r.clear().unwrap();
}

#[test]
fn clipping_colored_headers_keeps_graphemes_styles_and_resets() {
    let prompt = "\x1b[34m界 e\u{301}\x1b[0m via \x1b[31m👩‍💻 v1\x1b[0m\n❯ ";
    let mut terminal = vt100::Parser::new(10, 40, 0);
    let body = presentation::header_body(prompt, "", 11);
    terminal.process(body.as_bytes());
    assert_eq!(safe_text(&body), "界 e\u{301} via 👩‍💻");
    assert_cell_color(terminal.screen(), "via", vt100::Color::Default);
    assert_cell_color(terminal.screen(), "👩‍💻", vt100::Color::Idx(1));
    assert_eq!(terminal.screen().fgcolor(), vt100::Color::Default);
    let indexed = Palette::Ansi.normalize("\x1b[1;38;5;208mversion\x1b[0m");
    assert!(indexed.contains("\x1b[38;5;208m") && !indexed.contains("\x1b[5m"));
}

#[test]
fn golden_milestones_do_not_split_output_and_reset_only_after_compaction() {
    let (mut r, capture) = renderer(Palette::None, Mode::Theater);
    r.event(Event::Command("cargo test".into())).unwrap();
    r.event(Event::Output("run".into())).unwrap();
    r.event(usage(25)).unwrap();
    r.event(usage(30)).unwrap();
    r.event(Event::Output("ning\n".into())).unwrap();
    r.event(Event::Progress("✓ Command completed".into()))
        .unwrap();
    r.event(usage(95)).unwrap();
    r.event(usage(95)).unwrap();
    r.event(Event::Action("inspect file src/main.rs".into()))
        .unwrap();
    r.event(Event::ContextReset(1)).unwrap();
    r.event(Event::Progress("Context compacted".into()))
        .unwrap();
    r.event(usage(25)).unwrap();
    r.event(Event::Action("inspect file Cargo.toml".into()))
        .unwrap();
    let terminal = capture.terminal();
    assert_eq!(
        terminal.screen().contents().trim_end(),
        include_str!("../../tests/fixtures/renderer-context.txt").trim_end()
    );
    assert_eq!(capture.text().matches("Context:").count(), 3);
    assert!(!capture.text().contains("\x1b[32m"));
}

#[test]
fn icons_only_animate_and_completed_headers_and_arrow_are_static() {
    let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
    r.started = Instant::now() - Duration::from_millis(300);
    r.active_prompt().unwrap();
    let first = capture.terminal();
    assert_eq!(
        first.screen().contents().trim_end(),
        "~/Development/test 󰣏󰨐󰜋󰨐󰣏\n❯"
    );
    assert_cell_color(first.screen(), "~/Development", vt100::Color::Idx(4));
    assert_cell_color(first.screen(), "❯", vt100::Color::Idx(2));
    for column in 0.."~/Development/test".len() {
        assert_eq!(
            first.screen().cell(0, column as u16).unwrap().fgcolor(),
            vt100::Color::Idx(4)
        );
    }
    r.started = Instant::now() - Duration::from_millis(800);
    r.active_prompt().unwrap();
    assert_eq!(
        capture.terminal().screen().contents(),
        first.screen().contents()
    );
    r.event(Event::Command("rg --files".into())).unwrap();
    r.event(Event::Output("a.rs\n".into())).unwrap();
    r.event(Event::Progress("✓ Command completed".into()))
        .unwrap();
    r.active_prompt().unwrap();
    let terminal = capture.terminal();
    assert_eq!(
        terminal
            .screen()
            .contents()
            .matches("~/Development/test")
            .count(),
        2
    );
    assert_cell_color(terminal.screen(), "󰣏", vt100::Color::Idx(4)); // Completed header.
    r.event(Event::Stopped("Cancelling".into())).unwrap();
    let bytes = capture.bytes().len();
    // The loop's stopped guard prevents future ticks; clear must leave no footer.
    assert!(r.stopped && !r.active_drawn);
    assert!(!capture.terminal().screen().contents().ends_with('❯'));
    assert_eq!(capture.bytes().len(), bytes);
}

#[test]
fn editor_transition_preserves_buffer_diff_spacing_and_green_arrow() {
    let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
    let changes = presentation::Changes {
        files: vec![ChangedFile {
            path: "main.rs".into(),
            kind: "update".into(),
            diff: "-fn old() {}\n+fn new() {}".into(),
            content: Some("fn new() {}\n".into()),
        }],
        preview: false,
    };
    r.event(Event::Edit(changes)).unwrap();
    assert!(r.editor.is_some());
    r.event(Event::Command("cargo check".into())).unwrap();
    let terminal = capture.terminal();
    let text = terminal.screen().contents();
    assert!(
        text.contains("fn new() {}") && text.contains(":w  (already applied)"),
        "{text}"
    );
    assert!(
        text.contains(":w  (already applied)\n\n~/Development/test"),
        "{text}"
    );
    let row = text.lines().position(|s| s == "❯ cargo check").unwrap();
    assert_eq!(
        terminal.screen().cell(row as u16, 0).unwrap().fgcolor(),
        vt100::Color::Idx(2)
    );
    assert_cell_color(terminal.screen(), "+fn new", vt100::Color::Idx(2));
    assert_cell_color(terminal.screen(), "-fn old", vt100::Color::Idx(1));
}

#[test]
fn resized_active_prompt_never_rewinds_into_reflowed_history() {
    let (mut r, capture) = renderer(Palette::None, Mode::Theater);
    r.event(Event::Command("echo 界e\u{301}👩‍💻".into())).unwrap();
    r.event(Event::Output("preserved\n".into())).unwrap();
    r.event(Event::Progress("✓ Command completed".into()))
        .unwrap();
    r.active_prompt().unwrap();
    let mut terminal = capture.terminal();
    let offset = capture.bytes().len();
    terminal.screen_mut().set_size(100, 28);
    r.size_override = Some((28, 100));
    r.active_prompt().unwrap();
    let bytes = capture.bytes();
    assert!(!String::from_utf8_lossy(&bytes[offset..]).contains("[1A"));
    terminal.process(&bytes[offset..]);
    assert!(terminal.screen().contents().contains("preserved"));
    assert!(terminal.screen().contents().trim_end().ends_with('❯'));
    assert!(!capture.text().contains("38;2") && !capture.text().contains("[32m"));
    assert!(UnicodeWidthStr::width(safe_text(&r.header(true)).as_str()) <= 27);
}

#[test]
fn tiny_terminal_skips_unsafe_reserved_prompt_rows() {
    let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
    r.size_override = Some((2, 1));
    r.active_prompt().unwrap();
    assert!(capture.bytes().is_empty());
    assert!(!r.active_drawn);
}

#[test]
fn output_larger_than_old_chunk_limits_is_not_lost() {
    let (mut r, capture) = renderer(Palette::None, Mode::Concise);
    let text = format!("{}LAST LINE\n", "0123456789\n".repeat(2000));
    r.event(Event::Output(text.clone())).unwrap();
    r.finish_stream().unwrap();
    assert_eq!(capture.text(), text);
}

#[test]
fn original_long_commands_are_available_in_debug_and_modes_keep_errors() {
    for mode in [Mode::Theater, Mode::Concise, Mode::Final] {
        let (mut r, capture) = renderer(Palette::None, mode);
        r.event(Event::Message("hello".into())).unwrap();
        r.event(Event::Command("cargo test".into())).unwrap();
        r.event(Event::Output("test failed\n".into())).unwrap();
        r.event(Event::Diagnostic("exit 1".into())).unwrap();
        let text = capture.text();
        assert!(text.contains("exit 1"));
        assert_eq!(text.contains("Unknown command"), mode == Mode::Theater);
        assert_eq!(text.contains("cargo test"), mode != Mode::Final);
        assert_eq!(text.contains("test failed"), mode != Mode::Final);
    }
    let (mut r, capture) = renderer(Palette::None, Mode::Theater);
    r.debug = true;
    let original = format!(
        "/run/current-system/sw/bin/bash -c \"export PATH='/nix/store/{}':$PATH; cargo test\"",
        "compiler/bin:".repeat(500)
    );
    r.event(Event::Command(original.clone())).unwrap();
    assert!(capture.text().contains(&original));
    assert!(capture.text().contains("❯ cargo test"));
}

#[test]
fn golden_final_answer_is_shell_dialogue_not_an_executable_command() {
    let palette = Palette::Truecolor;
    let header = palette.style("34", "~/Development/test 󰣏󰨐󰜋󰨐󰣏");
    let mut bytes = Vec::new();
    write_answer_interaction(
        &mut bytes,
        "implemented this and that",
        &header,
        "fish",
        palette,
    )
    .unwrap();
    let mut terminal = vt100::Parser::new(30, 80, 0);
    // A normal stdout TTY applies ONLCR; unlike the raw-mode renderer this
    // helper must not manually add carriage returns.
    terminal.process(
        String::from_utf8(bytes)
            .unwrap()
            .replace('\n', "\r\n")
            .as_bytes(),
    );
    assert_eq!(
        terminal.screen().contents().trim(),
        include_str!("../../tests/fixtures/renderer-final.txt").trim()
    );
    assert_cell_color(terminal.screen(), "❯", vt100::Color::Idx(2));
    assert_cell_color(terminal.screen(), "fish: Unknown", vt100::Color::Idx(7));
    assert!(!terminal.screen().contents().contains("RECA"));
}

#[tokio::test]
async fn animation_lifecycle_does_not_duplicate_final_response_separator() {
    for animated in [false, true] {
        let (mut r, capture) = renderer(Palette::Truecolor, Mode::Theater);
        r.tty = true; // Model a TTY without changing this test process's terminal.
        r.event(Event::Command("cargo test".into())).unwrap();
        r.event(Event::Output("done\n".into())).unwrap();
        r.event(Event::Progress("✓ Command completed".into()))
            .unwrap();
        if animated {
            r.active_prompt().unwrap();
        }
        let (tx, rx) = mpsc::channel(1);
        drop(tx);
        r.run(rx).await.unwrap();
        r.tty = false;
        let mut answer = Vec::new();
        write_answer_interaction(
            &mut answer,
            "implemented this and that",
            &r.header(false),
            "fish",
            r.palette,
        )
        .unwrap();
        capture.0.lock().unwrap().extend_from_slice(
            String::from_utf8(answer)
                .unwrap()
                .replace('\n', "\r\n")
                .as_bytes(),
        );
        let text = capture.terminal().screen().contents();
        assert!(text.contains("done\n\n~/Development/test"), "{text}");
        assert!(!text.contains("\n\n\n"), "{text}");
        assert_eq!(text.matches("~/Development/test").count(), 2, "{text}");
        assert!(
            text.trim_end()
                .ends_with("fish: Unknown command: implemented")
        );
        assert!(!r.active_drawn && r.editor.is_none());
    }
}
