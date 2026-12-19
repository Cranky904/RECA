use crate::{
    app::{App, Overlay, Role},
    icons::Icons,
    image_render::{CellSize, ImagePlacement},
    markdown,
    theme::{COLOR_NAMES, ConversationLayout, Theme},
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Flex, Layout, Margin, Rect},
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, BorderType, Borders, Clear, List, ListItem, ListState, Padding, Paragraph,
        Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
    },
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

thread_local! { static MODAL_SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) }; }
thread_local! { static POPUP_OFFSET_X: std::cell::Cell<i16> = const { std::cell::Cell::new(0) }; }
thread_local! { static PICKER_ANCHOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! { static SUCCESS_PULSE: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) }; }
thread_local! { static ACTIVE_MAIN_RECT: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) }; }
thread_local! { static COMPOSER_MODEL_RECT: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) }; }
thread_local! { static LAST_POPUP_RECT: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) }; }
thread_local! { static TAB_HOVER_RECT: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) }; }
thread_local! { static RENDERING_OVERLAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! { static SETTINGS_CONTENT_RECT: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) }; }

#[derive(Default)]
pub struct RenderArtifacts {
    pub image_placements: Vec<ImagePlacement>,
    cell_size: CellSize,
    pub code_regions: Vec<CodeRegion>,
    pub editor_width: usize,
    pub conversation_regions: Vec<(Rect, usize)>,
    pub sidebar_new_chat: Option<Rect>,
    pub sidebar_search: Option<Rect>,
    pub sidebar_settings: Option<Rect>,
    pub sidebar_rect: Option<Rect>,
    pub select_options: Vec<(Rect, usize)>,
    pub checklist_region: Option<Rect>,
    pub work_activity_rect: Option<Rect>,
    pub work_tool_regions: Vec<(Rect, String)>,
    pub web_source_regions: Vec<(Rect, String)>,
    pub work_tool_call_rect: Option<Rect>,
    pub work_tool_result_rect: Option<Rect>,
    pub work_tool_call_max_scroll: u16,
    pub work_tool_result_max_scroll: u16,
    pub jump_to_bottom: Option<Rect>,
    pub idea_regions: Vec<(Rect, usize)>,
    pub conversation_height: usize,
    pub conversation_viewport_height: usize,
    pub conversation_text_rows: Vec<SelectableTextRow>,
    pub overlay_rows: Vec<(Rect, usize)>,
    pub settings_nav_regions: Vec<(Rect, usize)>,
    pub memory_card_regions: Vec<(Rect, usize)>,
    pub memory_node_regions: Vec<(Rect, usize)>,
    pub memory_map_rect: Option<Rect>,
    pub memory_list_rect: Option<Rect>,
    pub memory_scrollbar_rect: Option<Rect>,
    pub memory_list_visible: usize,
    pub memory_search_inner: Option<Rect>,
    pub memory_query_view_start: usize,
    pub memory_editor_regions: Vec<(Rect, usize)>,
    pub composer_rect: Option<Rect>,
    pub composer_model: Option<Rect>,
    pub composer_reasoning: Option<Rect>,
    pub composer_search: Option<Rect>,
    pub modal_rect: Option<Rect>,
    pub audio_regions: Vec<(Rect, uuid::Uuid)>,
    pub work_mode_switches: Vec<(Rect, String)>,
}

pub struct CodeRegion {
    pub rect: Rect,
    pub block_index: usize,
    pub action: Option<usize>,
}

pub struct SelectableTextRow {
    pub rect: Rect,
    pub text: String,
    pub message_index: usize,
}
fn animated_selection(app: &App) -> usize {
    app.animations
        .selection
        .value(std::time::Instant::now())
        .round()
        .max(0.0) as usize
}

fn selection_symbol(app: &App) -> &'static str {
    if Icons::from_config(&app.theme_config).is_none() {
        ""
    } else {
        "› "
    }
}

fn field_marker(app: &App, selected: bool, editing: bool) -> String {
    let icons = Icons::from_config(&app.theme_config);
    if icons.is_none() {
        String::new()
    } else if !selected {
        "  ".into()
    } else if editing {
        icons.decorate(icons.active(), "")
    } else {
        selection_symbol(app).to_owned()
    }
}
fn hovered(app: &App, rect: Rect) -> bool {
    let rendering_overlay = RENDERING_OVERLAY.with(std::cell::Cell::get);
    if app.overlay != Overlay::None && !rendering_overlay {
        return false;
    }
    app.hover_position.is_some_and(|(x, y)| {
        let point = (x, y).into();
        rect.contains(point)
            && (rendering_overlay
                || TAB_HOVER_RECT
                    .with(std::cell::Cell::get)
                    .is_none_or(|tab| tab.contains(point)))
    })
}

#[derive(Debug, Clone, Copy)]
struct ScreenLayout {
    main: Rect,
    sidebar: Option<Rect>,
    compact: bool,
}

fn calculate_screen_layout(
    area: Rect,
    config: &crate::theme::ThemeConfig,
    sidebar_progress: f32,
) -> ScreenLayout {
    let compact = area.width < 64 || area.height < 18;
    let outer = area.inner(Margin {
        horizontal: if compact { 1 } else { 3 },
        vertical: 1,
    });
    let width = config.sidebar_width.clamp(20, 48);
    let enough_width = config.conversation_layout == ConversationLayout::Top
        || area.width >= width.saturating_add(64);
    let visible = sidebar_progress > 0.001 && enough_width && area.height >= 18;
    if !visible {
        return ScreenLayout {
            main: outer,
            sidebar: None,
            compact,
        };
    }
    if config.conversation_layout == ConversationLayout::Top {
        let height = ((8.0 * sidebar_progress.clamp(0.0, 1.0)).round() as u16)
            .min(outer.height.saturating_sub(8));
        return ScreenLayout {
            main: Rect::new(
                outer.x,
                outer.y.saturating_add(height),
                outer.width,
                outer.height.saturating_sub(height),
            ),
            sidebar: (height > 0).then_some(Rect::new(outer.x, outer.y, outer.width, height)),
            compact,
        };
    }
    let base = area.inner(Margin {
        horizontal: 1,
        vertical: 1,
    });
    let consumed =
        ((width.saturating_add(1)) as f32 * sidebar_progress.clamp(0.0, 1.0)).round() as u16;
    let sidebar_shift = (width as f32 * sidebar_progress.clamp(0.0, 1.0)).round() as u16;
    let right = config.conversation_layout == ConversationLayout::Right;
    let (main, sidebar) = if right {
        (
            Rect::new(
                base.x,
                base.y,
                base.width.saturating_sub(consumed),
                base.height,
            ),
            Rect::new(
                base.right().saturating_sub(sidebar_shift),
                base.y,
                sidebar_shift,
                base.height,
            ),
        )
    } else {
        (
            Rect::new(
                base.x.saturating_add(consumed),
                base.y,
                base.width.saturating_sub(consumed),
                base.height,
            ),
            Rect::new(base.x, base.y, sidebar_shift, base.height),
        )
    };
    ScreenLayout {
        main,
        sidebar: Some(sidebar),
        compact,
    }
}

fn calculate_work_activity_layout(main: Rect, app: &App) -> (Rect, Option<Rect>) {
    const PANEL_WIDTH: u16 = 34;
    const GAP: u16 = 1;
    if !app.chat().work_mode
        || !app.theme_config.work_activity_panel
        || main.width < PANEL_WIDTH + GAP + 48
        || main.height < 18
    {
        return (main, None);
    }
    let panel_on_left = app.theme_config.conversation_layout == ConversationLayout::Right;
    if panel_on_left {
        (
            Rect::new(
                main.x + PANEL_WIDTH + GAP,
                main.y,
                main.width - PANEL_WIDTH - GAP,
                main.height,
            ),
            Some(Rect::new(main.x, main.y, PANEL_WIDTH, main.height)),
        )
    } else {
        (
            Rect::new(main.x, main.y, main.width - PANEL_WIDTH - GAP, main.height),
            Some(Rect::new(
                main.right() - PANEL_WIDTH,
                main.y,
                PANEL_WIDTH,
                main.height,
            )),
        )
    }
}

pub fn render(frame: &mut Frame, app: &App) -> RenderArtifacts {
    let mut artifacts = RenderArtifacts {
        cell_size: CellSize::detect(),
        ..RenderArtifacts::default()
    };
    let theme = app.theme();
    // Ratatui's styled Block updates cell styles but does not erase old symbols.
    // Clear the complete frame first so shrinking/closing overlays cannot leave
    // glyphs behind in otherwise empty underlying UI cells.
    frame.render_widget(Clear, frame.area());
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.background)),
        frame.area(),
    );
    let area = frame.area();
    let screen = calculate_screen_layout(
        area,
        &app.theme_config,
        app.animations.sidebar.value(std::time::Instant::now()),
    );
    let (main, work_activity) = calculate_work_activity_layout(screen.main, app);
    artifacts.work_activity_rect = work_activity;
    ACTIVE_MAIN_RECT.with(|rect| rect.set(Some(main)));
    COMPOSER_MODEL_RECT.with(|rect| rect.set(None));
    let sidebar = screen.sidebar;
    TAB_HOVER_RECT.with(|rect| rect.set(None));
    let compact = screen.compact;
    let active_conversation =
        !app.chat().messages.is_empty() || app.is_thinking() || app.editing_message.is_some();
    let chat_main = if active_conversation {
        Rect::new(
            main.x,
            main.y,
            main.width,
            main.height
                .saturating_add(area.bottom().saturating_sub(main.bottom())),
        )
    } else {
        main
    };
    let rows = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(4),
        Constraint::Length(idea_drawer_height(app)),
        Constraint::Length(1),
        Constraint::Length(composer_height(app, main.width)),
    ])
    .split(chat_main);
    artifacts.editor_width = rows[4].width.saturating_sub(4).max(1) as usize;
    if app.overlay == Overlay::PresetEdit && app.preset_editing && app.preset_field == 2 {
        artifacts.editor_width = popup(frame, 72, 31).width.saturating_sub(8).max(1) as usize;
    }
    if app.chat().messages.is_empty() && !app.is_thinking() && app.editing_message.is_none() {
        render_empty_chat(frame, main, app, &theme, &mut artifacts);
    } else {
        render_header(
            frame,
            rows[0],
            app,
            &theme,
            compact,
            sidebar.is_some(),
            &mut artifacts,
        );
        render_conversation(frame, rows[1], app, &theme, &mut artifacts);
        if rows[2].height > 0 {
            render_idea_drawer(frame, rows[2], app, &theme, &mut artifacts);
        }
        let composer = if app.animations.composer_dock_chat == Some(app.chat().id) {
            let progress = app
                .animations
                .composer_dock
                .value(std::time::Instant::now());
            interpolate_rect(
                landing_composer_rect(main, rows[4].height),
                rows[4],
                progress,
            )
        } else {
            rows[4]
        };
        artifacts.editor_width = composer.width.saturating_sub(4).max(1) as usize;
        render_composer_metadata(frame, composer, app, &theme, &mut artifacts);
        render_composer(frame, composer, app, &theme, &mut artifacts);
    }
    if let Some(activity) = work_activity {
        render_work_activity(frame, activity, app, &theme, &mut artifacts);
    }
    if let Some(sidebar) = sidebar {
        render_sidebar(frame, sidebar, app, &theme, &mut artifacts);
    }
    let display_overlay = if app.overlay == Overlay::None && app.animations.model_picker_closing {
        Overlay::None
    } else if app.overlay == Overlay::None {
        app.animations.closing_overlay.unwrap_or(Overlay::None)
    } else {
        app.overlay
    };
    let now = std::time::Instant::now();
    let picker_value = app.animations.model_picker.value(now);
    let picker_scale = if app.theme_config.animations == crate::theme::AnimationLevel::Reduced {
        0.98 + picker_value * 0.02
    } else {
        0.92 + picker_value * 0.08
    };
    let modal_value = if display_overlay == Overlay::Models
        && app.model_picker_target == crate::app::ModelPickerTarget::QuickChat
    {
        1.0
    } else if display_overlay == Overlay::Models {
        picker_scale
    } else if display_overlay == Overlay::None {
        1.0
    } else {
        app.animations.modal.value(now)
    };
    MODAL_SCALE.with(|scale| scale.set(modal_value));
    let page_progress = app.animations.settings_page.value(now);
    let sliding_from_list = app.animations.previous_settings_page == Some(Overlay::Settings)
        && !app.animations.settings_page.finished(now);
    let sliding_to_list = display_overlay == Overlay::Settings
        && app.animations.previous_settings_page.is_some()
        && !app.animations.settings_page.finished(now);
    if let Some(previous) = app.animations.previous_settings_page
        && !app.animations.settings_page.finished(now)
    {
        if sliding_to_list {
            render_overlay(frame, app, &theme, previous, &mut artifacts);
        } else if !sliding_from_list {
            let distance = frame.area().width.min(12) as f32;
            let direction = app.animations.settings_direction;
            POPUP_OFFSET_X
                .with(|offset| offset.set((-direction * page_progress * distance).round() as i16));
            render_overlay(frame, app, &theme, previous, &mut artifacts);
            POPUP_OFFSET_X.with(|offset| {
                offset.set((direction * (1.0 - page_progress) * distance).round() as i16)
            });
        }
    }
    let shake = if app.animations.shake_target == Some(display_overlay)
        && !app.animations.shake.finished(now)
    {
        let progress = app.animations.shake.value(now);
        ((progress * std::f32::consts::PI * 6.0).sin() * (1.0 - progress) * 2.0).round() as i16
    } else {
        0
    };
    POPUP_OFFSET_X.with(|offset| offset.set(offset.get().saturating_add(shake)));
    let pulse = if app.animations.pulse_target == Some(display_overlay)
        && !app.animations.pulse.finished(now)
    {
        let progress = app.animations.pulse.value(now);
        (std::f32::consts::PI * progress).sin().max(0.0)
    } else {
        0.0
    };
    SUCCESS_PULSE.with(|value| value.set(pulse));
    if app.animations.model_picker_closing
        && app.overlay != Overlay::Models
        && app.animations.previous_settings_page.is_none()
        && !app.animations.model_picker.finished(now)
    {
        MODAL_SCALE.with(|scale| scale.set(picker_scale));
        render_overlay(frame, app, &theme, Overlay::Models, &mut artifacts);
        MODAL_SCALE.with(|scale| scale.set(1.0));
    }
    if !sliding_to_list {
        render_overlay(frame, app, &theme, display_overlay, &mut artifacts);
    }
    POPUP_OFFSET_X.with(|offset| offset.set(0));
    SUCCESS_PULSE.with(|value| value.set(0.0));
    if display_overlay != Overlay::None {
        if display_overlay != Overlay::WorkToolDetail {
            artifacts.web_source_regions.clear();
        }
        if !(display_overlay == Overlay::WorkToolDetail
            && app.overlay == Overlay::WorkToolDetail
            && app.work_tool_detail_id.is_some())
        {
            artifacts.image_placements.clear();
        }
        artifacts.code_regions.clear();
    }
    let toast_area = Rect::new(
        main.x,
        rows[0].bottom(),
        main.width,
        rows[2].y.saturating_sub(rows[0].bottom()),
    );
    render_toasts(frame, app, &theme, toast_area);
    TAB_HOVER_RECT.with(|rect| rect.set(None));
    artifacts
}

fn render_work_activity(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    theme: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let border = match app.theme_config.conversation_layout {
        ConversationLayout::Right => Borders::RIGHT,
        ConversationLayout::Left | ConversationLayout::Top => Borders::LEFT,
    };
    let block = Block::default()
        .borders(border)
        .border_style(Style::default().fg(theme.surface_high))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let icons = Icons::from_config(&app.theme_config);
    let activities = work_activities(app);
    let active = app.is_thinking();
    let status = if active {
        "Working"
    } else if activities.is_empty() {
        "Idle"
    } else {
        "Completed"
    };
    let status_icon = if active {
        icons.active()
    } else if activities.is_empty() {
        icons.task_pending()
    } else {
        icons.success()
    };
    let status_label = icons.decorate(status_icon, status);
    let elapsed_ms = if let Some(started) = app.pending_since {
        started.elapsed().as_millis() as u64
    } else {
        latest_work_duration(app)
    };
    let elapsed = (elapsed_ms > 0).then(|| format_work_duration(elapsed_ms));
    let width = inner.width as usize;
    let mut lines = vec![
        Line::styled(
            "ACTIVITY",
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Line::from(""),
        activity_heading("STATUS", theme),
        Line::styled(
            activity_columns(&status_label, elapsed.as_deref().unwrap_or(""), width),
            Style::default().fg(if active { theme.accent } else { theme.text }),
        ),
        Line::from(""),
    ];

    lines.push(activity_heading("CONTEXT", theme));
    let percent = if app.chat().context_limit_tokens == 0 {
        0
    } else {
        app.chat()
            .context_used_tokens
            .saturating_mul(100)
            .div_ceil(app.chat().context_limit_tokens)
            .min(100)
    };
    let bar_width = width.saturating_sub(6).max(4);
    let filled = bar_width.saturating_mul(percent) / 100;
    lines.push(Line::from(vec![
        Span::styled("█".repeat(filled), Style::default().fg(theme.accent)),
        Span::styled(
            "░".repeat(bar_width.saturating_sub(filled)),
            Style::default().fg(theme.muted),
        ),
        Span::styled(format!("  {percent}%"), Style::default().fg(theme.text)),
    ]));

    lines.push(Line::from(""));
    lines.push(activity_heading("TOOLS", theme));
    let checklist_height = work_activity_checklist_height(
        app,
        inner
            .height
            .saturating_sub(lines.len() as u16)
            .saturating_sub(1),
    );
    let checklist_gap = u16::from(checklist_height > 0);
    let available = (inner.height as usize)
        .saturating_sub(lines.len())
        .saturating_sub((checklist_height + checklist_gap) as usize);
    if activities.is_empty() && available > 0 {
        lines.push(Line::styled(
            "No tool activity",
            Style::default().fg(theme.muted),
        ));
    } else {
        let (hidden, visible) = visible_work_activities(&activities, available);
        if hidden > 0 {
            lines.push(Line::styled(
                format!(
                    "Previously used {hidden} {}",
                    if hidden == 1 { "tool" } else { "tools" }
                ),
                Style::default().fg(theme.muted),
            ));
        }
        for (index, activity) in visible.iter().enumerate() {
            let row = Rect::new(
                inner.x,
                inner.y.saturating_add(lines.len() as u16),
                inner.width,
                1,
            );
            let selected = app.overlay == Overlay::WorkToolDetail
                && app.work_tool_detail_id.as_deref() == Some(activity.id.as_str());
            if hovered(app, row) || selected {
                frame.render_widget(
                    Block::default().style(Style::default().bg(theme.surface_high)),
                    row,
                );
            }
            artifacts.work_tool_regions.push((row, activity.id.clone()));
            let marker = match activity.status {
                crate::app::WorkToolStatus::Running => icons.active(),
                crate::app::WorkToolStatus::Success => icons.success(),
                crate::app::WorkToolStatus::Error => icons.error(),
            };
            let label = icons.decorate(marker, &activity.label);
            let color = match activity.status {
                crate::app::WorkToolStatus::Running => theme.accent,
                crate::app::WorkToolStatus::Success => theme.text,
                crate::app::WorkToolStatus::Error => theme.user,
            };
            let color = if hidden > 0 && index == 0 {
                blend_color(theme.surface_high, color, 0.25)
            } else if hidden > 0 && index == 1 {
                blend_color(theme.muted, color, 0.35)
            } else {
                color
            };
            lines.push(Line::styled(
                activity_columns(&label, &activity.detail, width),
                Style::default().fg(color),
            ));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
    if checklist_height > 0 {
        let checklist = Rect::new(
            inner.x,
            inner.bottom().saturating_sub(checklist_height),
            inner.width,
            checklist_height,
        );
        render_activity_checklist(frame, checklist, app, theme);
        artifacts.checklist_region = Some(checklist);
    }
}

fn work_activity_checklist_height(app: &App, available: u16) -> u16 {
    if app.chat().tasks.is_empty() || available == 0 {
        0
    } else if app.chat().checklist_collapsed {
        1
    } else {
        (app.chat().tasks.len() as u16 + 1).min(6).min(available)
    }
}

fn render_activity_checklist(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let icons = Icons::from_config(&app.theme_config);
    let completed = app
        .chat()
        .tasks
        .iter()
        .filter(|task| task.status == crate::app::TaskStatus::Completed)
        .count();
    let marker = if app.chat().checklist_collapsed {
        icons.collapsed()
    } else {
        icons.expanded()
    };
    let heading = activity_columns(
        &icons.decorate(marker, "CHECKLIST"),
        &format!("{completed}/{}", app.chat().tasks.len()),
        area.width as usize,
    );
    let mut lines = vec![Line::styled(
        heading,
        Style::default()
            .fg(if app.chat().checklist_collapsed {
                theme.muted
            } else {
                theme.accent
            })
            .add_modifier(Modifier::BOLD),
    )];
    if !app.chat().checklist_collapsed {
        lines.extend(
            app.chat()
                .tasks
                .iter()
                .take(area.height.saturating_sub(1) as usize)
                .map(|task| task_line(task, theme, icons)),
        );
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn visible_work_activities<'a>(
    activities: &'a [&'a crate::app::WorkToolActivity],
    available: usize,
) -> (usize, &'a [&'a crate::app::WorkToolActivity]) {
    if activities.len() <= available {
        return (0, activities);
    }
    let visible = available.saturating_sub(1);
    let hidden = activities.len().saturating_sub(visible);
    (hidden, &activities[hidden..])
}

fn activity_heading(text: &'static str, theme: &Theme) -> Line<'static> {
    Line::styled(
        text,
        Style::default()
            .fg(theme.muted)
            .add_modifier(Modifier::BOLD),
    )
}

fn activity_columns(left: &str, right: &str, width: usize) -> String {
    if right.is_empty() {
        return ellipsize_display(left, width);
    }
    let right = ellipsize_display(right, width.saturating_sub(2));
    let right_width = right.width();
    let left_width = width.saturating_sub(right_width + 1);
    let left = ellipsize_display(left, left_width);
    format!(
        "{left}{}{right}",
        " ".repeat(width.saturating_sub(left.width() + right_width))
    )
}

fn work_activities(app: &App) -> Vec<&crate::app::WorkToolActivity> {
    let mut activities = app
        .chat()
        .messages
        .iter()
        .flat_map(|message| message.response_parts.iter())
        .filter_map(|part| match part {
            crate::app::ResponsePart::WorkTool(activity) => Some(activity),
            _ => None,
        })
        .collect::<Vec<_>>();
    activities.extend(app.stream_parts.iter().filter_map(|part| match part {
        crate::app::ResponsePart::WorkTool(activity) => Some(activity),
        _ => None,
    }));
    activities
}

fn latest_work_duration(app: &App) -> u64 {
    app.chat()
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant)
        .map(|message| {
            message
                .response_parts
                .iter()
                .filter_map(|part| match part {
                    crate::app::ResponsePart::WorkSeparator(elapsed_ms) => Some(*elapsed_ms),
                    _ => None,
                })
                .sum()
        })
        .unwrap_or(0)
}

fn work_activity_by_id<'a>(app: &'a App, id: &str) -> Option<&'a crate::app::WorkToolActivity> {
    work_activities(app)
        .into_iter()
        .find(|activity| activity.id == id)
}

fn tool_detail_area(frame: &Frame, anchor: Option<Rect>) -> Rect {
    let mut area = popup(frame, 72, 28);
    let Some(anchor) = anchor.filter(|anchor| anchor.width > 0 && anchor.height > 0) else {
        return area;
    };
    let screen = frame.area();
    let left = anchor.x.saturating_sub(screen.x);
    let right = screen.right().saturating_sub(anchor.right());
    let place_left = left >= right;
    let available = if place_left { left } else { right }.saturating_sub(1);
    if available >= 28 {
        area.width = area.width.min(available);
        area.x = if place_left {
            anchor.x.saturating_sub(area.width + 1)
        } else {
            anchor.right().saturating_add(1)
        };
    }
    let centered_y = anchor
        .y
        .saturating_add(anchor.height / 2)
        .saturating_sub(area.height / 2);
    area.y = centered_y.clamp(
        screen.y,
        screen.bottom().saturating_sub(area.height).max(screen.y),
    );
    LAST_POPUP_RECT.with(|rect| rect.set(Some(area)));
    area
}

fn tool_value_text(value: Option<&serde_json::Value>, empty: &str) -> String {
    match value {
        None => empty.to_owned(),
        Some(serde_json::Value::String(value)) => value.clone(),
        Some(value) => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

fn render_tool_value(frame: &mut Frame, area: Rect, text: String, scroll: u16, t: &Theme) -> u16 {
    if area.width == 0 || area.height == 0 {
        return 0;
    }
    let lines = text
        .lines()
        .map(|line| Line::raw(line.to_owned()))
        .collect::<Vec<_>>();
    let content_length = rendered_lines_height(&lines, area.width).max(1);
    let max_scroll = content_length
        .saturating_sub(area.height as usize)
        .min(u16::MAX as usize) as u16;
    let scroll = scroll.min(max_scroll);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .style(Style::default().fg(t.text).bg(t.surface)),
        area,
    );
    if max_scroll > 0 {
        let mut state = ScrollbarState::new(content_length)
            .position(scroll as usize)
            .viewport_content_length(area.height as usize);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("█")
                .track_symbol(Some("│"))
                .begin_symbol(None)
                .end_symbol(None)
                .thumb_style(t.accent)
                .track_style(t.surface_high),
            Rect::new(area.right().saturating_sub(1), area.y, 1, area.height),
            &mut state,
        );
    }
    max_scroll
}

fn stable_tool_attachment_id(id: &str) -> uuid::Uuid {
    use std::hash::{Hash, Hasher};
    let mut first = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut first);
    let mut second = std::collections::hash_map::DefaultHasher::new();
    "reca-work-tool-media".hash(&mut second);
    id.hash(&mut second);
    let mut bytes = [0_u8; 16];
    bytes[..8].copy_from_slice(&first.finish().to_be_bytes());
    bytes[8..].copy_from_slice(&second.finish().to_be_bytes());
    uuid::Uuid::from_bytes(bytes)
}

fn work_tool_media_attachment(
    app: &App,
    activity: &crate::app::WorkToolActivity,
) -> Option<crate::app::Attachment> {
    let kind = match activity.name.as_str() {
        "generate_image" => crate::app::AttachmentKind::Image,
        "generate_music" | "generate_audio" => crate::app::AttachmentKind::Audio,
        _ => return None,
    };
    let result = activity.result.as_ref()?;
    let attachment_id = result["attachment_id"]
        .as_str()
        .and_then(|id| uuid::Uuid::parse_str(id).ok());
    let path = result["path"].as_str();
    let matches_result = |attachment: &&crate::app::Attachment| {
        attachment.kind == kind
            && (attachment_id == Some(attachment.id)
                || path.is_some_and(|path| attachment.path.to_string_lossy() == path))
    };
    if let Some(attachment) = app
        .chat()
        .messages
        .iter()
        .flat_map(|message| message.attachments.iter())
        .find(matches_result)
        .cloned()
        .or_else(|| {
            app.active_runtime()
                .into_iter()
                .flat_map(|runtime| runtime.generated_attachments.iter())
                .find(matches_result)
                .cloned()
        })
    {
        return Some(attachment);
    }
    if kind != crate::app::AttachmentKind::Image {
        return None;
    }
    let path = std::path::PathBuf::from(path?);
    if !path.is_file() {
        return None;
    }
    Some(crate::app::Attachment {
        id: attachment_id.unwrap_or_else(|| stable_tool_attachment_id(&activity.id)),
        name: path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("generated image")
            .to_owned(),
        path,
        mime_type: result["mime_type"]
            .as_str()
            .unwrap_or("image/png")
            .to_owned(),
        kind,
        size: result["size_bytes"].as_u64().unwrap_or(0),
        width: result["width"]
            .as_u64()
            .or_else(|| {
                result
                    .pointer("/dimensions/width")
                    .and_then(|value| value.as_u64())
            })
            .and_then(|value| u32::try_from(value).ok()),
        height: result["height"]
            .as_u64()
            .or_else(|| {
                result
                    .pointer("/dimensions/height")
                    .and_then(|value| value.as_u64())
            })
            .and_then(|value| u32::try_from(value).ok()),
        duration_seconds: None,
        generation: None,
    })
}

fn render_work_tool_media(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    attachment: &crate::app::Attachment,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    match attachment.kind {
        crate::app::AttachmentKind::Image => {
            frame.render_widget(
                Paragraph::new(attachment_line(
                    attachment,
                    t,
                    Icons::from_config(&app.theme_config),
                    app.theme_config.cost_currency,
                ))
                .style(Style::default().bg(t.surface)),
                Rect::new(area.x, area.y, area.width, 1),
            );
            let preview = Rect::new(
                area.x,
                area.y.saturating_add(1),
                area.width,
                area.height.saturating_sub(1),
            );
            let (width, height) = image_cell_size(
                attachment,
                preview.width,
                preview.height,
                artifacts.cell_size,
            );
            if width > 0 && height > 0 {
                let rect = Rect::new(preview.x, preview.y, width, height);
                artifacts.image_placements.push(ImagePlacement {
                    attachment: attachment.clone(),
                    message_id: None,
                    rect,
                    cell_size: artifacts.cell_size,
                    viewport: area,
                    scroll: 0,
                });
            }
        }
        crate::app::AttachmentKind::Audio => {
            frame.render_widget(
                Paragraph::new(audio_attachment_lines(attachment, app, t, area.width))
                    .style(Style::default().bg(t.surface)),
                area,
            );
            artifacts.audio_regions.push((area, attachment.id));
        }
        crate::app::AttachmentKind::Text => {}
    }
}

fn append_web_activity(
    lines: &mut Vec<Line<'_>>,
    sources: &mut Vec<(usize, String)>,
    activity: &crate::app::WorkToolActivity,
    width: u16,
    t: &Theme,
) {
    if !crate::web::is_tool(&activity.name) {
        return;
    }
    lines.push(Line::styled(
        crate::web::activity(&activity.name, &activity.arguments),
        Style::default().fg(t.muted),
    ));
    if let Some(result) = activity.result.as_ref() {
        lines.push(Line::styled(
            crate::web::summary(&activity.name, result),
            Style::default().fg(t.muted),
        ));
        for (title, url) in crate::web::source_links(result).into_iter().take(3) {
            sources.push((rendered_lines_height(lines, width), url.clone()));
            let host = reqwest::Url::parse(&url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            lines.push(Line::styled(
                ellipsize_display(&format!("  {title} · {host}"), width as usize),
                Style::default()
                    .fg(t.accent)
                    .add_modifier(Modifier::UNDERLINED),
            ));
        }
    }
    lines.push(Line::from(""));
}

fn render_web_result(
    frame: &mut Frame,
    area: Rect,
    activity: &crate::app::WorkToolActivity,
    scroll: u16,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) -> u16 {
    let result = activity.result.as_ref().unwrap();
    let mut lines = vec![
        Line::styled(
            crate::web::summary(&activity.name, result),
            Style::default().fg(t.muted),
        ),
        Line::from(""),
    ];
    let mut sources = Vec::new();
    for (title, url) in crate::web::source_links(result) {
        sources.push((rendered_lines_height(&lines, area.width), url.clone()));
        lines.push(Line::styled(
            ellipsize_display(&format!("{title} · {url}"), area.width as usize),
            Style::default()
                .fg(t.accent)
                .add_modifier(Modifier::UNDERLINED),
        ));
    }
    lines.push(Line::from(""));
    lines.extend(
        crate::web::readable_content(result)
            .lines()
            .map(|s| Line::raw(s.to_owned())),
    );
    let max_scroll = rendered_lines_height(&lines, area.width)
        .saturating_sub(area.height as usize)
        .min(u16::MAX as usize) as u16;
    let scroll = scroll.min(max_scroll);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .style(Style::default().fg(t.text).bg(t.surface)),
        area,
    );
    for (row, url) in sources {
        if row >= scroll as usize && row < scroll as usize + area.height as usize {
            artifacts.web_source_regions.push((
                Rect::new(
                    area.x,
                    area.y + (row - scroll as usize) as u16,
                    area.width,
                    1,
                ),
                url,
            ));
        }
    }
    max_scroll
}

fn render_work_tool_detail(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let Some(id) = app.work_tool_detail_id.as_deref() else {
        return;
    };
    let anchor = artifacts
        .work_tool_regions
        .iter()
        .find(|(_, activity_id)| activity_id == id)
        .map(|(rect, _)| *rect)
        .or(artifacts.work_activity_rect);
    let area = tool_detail_area(frame, anchor);
    artifacts.modal_rect = Some(area);
    artifacts.image_placements.clear();
    artifacts.audio_regions.clear();
    artifacts.web_source_regions.clear();
    frame.render_widget(Clear, area);

    let Some(activity) = work_activity_by_id(app, id) else {
        frame.render_widget(
            Paragraph::new("This tool call is no longer available.")
                .block(popup_block("Tool call", t))
                .style(Style::default().fg(t.muted)),
            area,
        );
        return;
    };
    let status = match activity.status {
        crate::app::WorkToolStatus::Running => "running",
        crate::app::WorkToolStatus::Success => "completed",
        crate::app::WorkToolStatus::Error => "failed",
    };
    let title = format!("{} · {status}", activity.name);
    let block = popup_block(&title, t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 5 {
        return;
    }

    let call_height = (inner.height * 2 / 5).max(2);
    let sections = Layout::vertical([
        Constraint::Length(call_height),
        Constraint::Length(1),
        Constraint::Min(2),
    ])
    .split(inner);
    let call = sections[0];
    let result = sections[2];
    let call_header = Rect::new(call.x, call.y, call.width, 1);
    let call_body = Rect::new(
        call.x,
        call.y.saturating_add(1),
        call.width,
        call.height.saturating_sub(1),
    );
    let result_header = Rect::new(result.x, result.y, result.width, 1);
    let result_content = Rect::new(
        result.x,
        result.y.saturating_add(1),
        result.width,
        result.height.saturating_sub(1),
    );
    artifacts.work_tool_call_rect = Some(call);
    artifacts.work_tool_result_rect = Some(result);

    let header_style = |focused: bool| {
        Style::default()
            .fg(if focused { t.accent } else { t.muted })
            .bg(if focused { t.surface_high } else { t.surface })
            .add_modifier(Modifier::BOLD)
    };
    frame.render_widget(
        Paragraph::new("TOOL CALL").style(header_style(app.work_tool_detail_section == 0)),
        call_header,
    );
    frame.render_widget(
        Paragraph::new("─".repeat(sections[1].width as usize))
            .style(Style::default().fg(t.surface_high).bg(t.surface)),
        sections[1],
    );
    frame.render_widget(
        Paragraph::new("RETURN").style(header_style(app.work_tool_detail_section == 1)),
        result_header,
    );

    artifacts.work_tool_call_max_scroll = render_tool_value(
        frame,
        call_body,
        tool_value_text(
            (!activity.arguments.is_null()).then_some(&activity.arguments),
            "No arguments",
        ),
        app.work_tool_call_scroll,
        t,
    );

    let media = work_tool_media_attachment(app, activity);
    let media_height = media
        .as_ref()
        .map_or(0, |attachment| match attachment.kind {
            crate::app::AttachmentKind::Image if result_content.height >= 6 => {
                (result_content.height / 2).clamp(4, 8)
            }
            crate::app::AttachmentKind::Audio if result_content.height >= 4 => 2,
            _ => 0,
        });
    let media_gap = u16::from(media_height > 0);
    let result_body = Rect::new(
        result_content.x,
        result_content.y,
        result_content.width,
        result_content
            .height
            .saturating_sub(media_height + media_gap),
    );
    artifacts.work_tool_result_max_scroll =
        if crate::web::is_tool(&activity.name) && activity.result.is_some() {
            render_web_result(
                frame,
                result_body,
                activity,
                app.work_tool_result_scroll,
                t,
                artifacts,
            )
        } else {
            render_tool_value(
                frame,
                result_body,
                tool_value_text(
                    activity.result.as_ref(),
                    if activity.status == crate::app::WorkToolStatus::Running {
                        "Waiting for tool return…"
                    } else {
                        "No return value"
                    },
                ),
                app.work_tool_result_scroll,
                t,
            )
        };
    if let Some(attachment) = media.filter(|_| media_height > 0) {
        let media_area = Rect::new(
            result_content.x,
            result_content.bottom().saturating_sub(media_height),
            result_content.width,
            media_height,
        );
        render_work_tool_media(frame, media_area, app, &attachment, t, artifacts);
    }
}

fn render_overlay(
    frame: &mut Frame,
    app: &App,
    theme: &Theme,
    overlay: Overlay,
    artifacts: &mut RenderArtifacts,
) {
    let was_rendering_overlay = RENDERING_OVERLAY.with(std::cell::Cell::get);
    RENDERING_OVERLAY.with(|value| value.set(true));
    LAST_POPUP_RECT.with(|rect| rect.set(None));
    artifacts.settings_nav_regions.clear();
    PICKER_ANCHOR.with(|anchor| anchor.set(overlay == Overlay::Models));
    let settings_content = if matches!(
        overlay,
        Overlay::Preferences
            | Overlay::Appearance
            | Overlay::ApiKey
            | Overlay::ModelSettings
            | Overlay::Presets
            | Overlay::Memories
            | Overlay::Recall
            | Overlay::SearchSettings
            | Overlay::Keybinds
    ) {
        render_settings_shell(frame, app, theme, overlay, artifacts)
    } else {
        None
    };
    SETTINGS_CONTENT_RECT.with(|rect| rect.set(settings_content));
    if settings_content.is_some_and(|rect| rect.width < 20) {
        SETTINGS_CONTENT_RECT.with(|rect| rect.set(None));
        PICKER_ANCHOR.with(|anchor| anchor.set(false));
        RENDERING_OVERLAY.with(|value| value.set(was_rendering_overlay));
        return;
    }
    match overlay {
        Overlay::None => {}
        Overlay::Chats => render_chats(frame, app, theme),
        Overlay::Help => render_help(frame, app, theme),
        Overlay::Settings => render_settings(frame, app, theme, artifacts),
        Overlay::Preferences => render_preferences(frame, app, theme, artifacts),
        Overlay::Appearance => render_appearance(frame, app, theme, artifacts),
        Overlay::Rename => render_rename(frame, app, theme),
        Overlay::ApiKey => render_api_key(frame, app, theme),
        Overlay::Models => render_models(frame, app, theme),
        Overlay::ModelSettings => render_model_settings(frame, app, theme, artifacts),
        Overlay::SearchSettings => render_search_settings(frame, app, theme, artifacts),
        Overlay::TextActions => render_text_actions(frame, app, theme, artifacts),
        Overlay::ConversationActions => render_conversation_actions(frame, app, theme, artifacts),
        Overlay::AttachmentPath => render_attachment_path(frame, app, theme),
        Overlay::QuickPreset => render_quick_preset(frame, app, theme),
        Overlay::Presets => render_presets(frame, app, theme, artifacts),
        Overlay::PresetEdit => render_preset_edit(frame, app, theme),
        Overlay::Memories => render_memories(frame, app, theme, artifacts),
        Overlay::Recall => render_recall(frame, app, theme, artifacts),
        Overlay::MemoryEdit => render_memory_edit(frame, app, theme, artifacts),
        Overlay::MemoryDeleteConfirm => render_memory_delete_confirm(frame, app, theme, artifacts),
        Overlay::MemoryConfirm => render_memory_confirm(frame, app, theme),
        Overlay::FilesystemConfirm => render_filesystem_confirm(frame, app, theme, artifacts),
        Overlay::CommandConfirm => render_command_confirm(frame, app, theme, artifacts),
        Overlay::WorkspacePath => render_workspace_path(frame, app, theme),
        Overlay::Tasks => render_tasks(frame, app, theme),
        Overlay::CodeActions => render_code_actions(frame, app, theme),
        Overlay::CodeSavePath => render_code_save_path(frame, app, theme),
        Overlay::CodeRunConfirm => render_code_run_confirm(frame, app, theme),
        Overlay::CodeRunOutput => render_code_run_output(frame, app, theme),
        Overlay::Keybinds => render_keybinds(frame, app, theme, artifacts),
        Overlay::KeybindConflict => render_keybind_conflict(frame, app, theme),
        Overlay::Select => render_select(frame, app, theme, artifacts),
        Overlay::WorkToolDetail => render_work_tool_detail(frame, app, theme, artifacts),
    }
    SETTINGS_CONTENT_RECT.with(|rect| rect.set(None));
    PICKER_ANCHOR.with(|anchor| anchor.set(false));
    RENDERING_OVERLAY.with(|value| value.set(was_rendering_overlay));
}

fn render_select(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let Some(state) = app.select.as_ref() else {
        return;
    };
    let options = app.select_options(state.kind);
    let title = match state.kind {
        crate::app::SelectKind::Theme => "Theme",
        crate::app::SelectKind::IconStyle => "Icon style",
        crate::app::SelectKind::Animation => "Animation mode",
        crate::app::SelectKind::ConversationLayout => "Conversation layout",
        crate::app::SelectKind::CostCurrency => "Cost currency",
        crate::app::SelectKind::MemoryAccess => "Memory access",
        crate::app::SelectKind::FilesystemAccess => "Filesystem access",
        crate::app::SelectKind::ComputerAccess => "Computer access",
        crate::app::SelectKind::ReasoningLevel => "Reasoning level",
        crate::app::SelectKind::DefaultReasoning => "Default reasoning",
        crate::app::SelectKind::IndexingMode => "Indexing mode",
        crate::app::SelectKind::Language => crate::i18n::tr(app.language, "Language"),
    };
    // Keep the settings page visible. Only the select itself uses the modal scale.
    let scale = MODAL_SCALE.with(std::cell::Cell::get);
    let offset = POPUP_OFFSET_X.with(std::cell::Cell::get);
    MODAL_SCALE.with(|value| value.set(1.0));
    POPUP_OFFSET_X.with(|value| value.set(0));
    render_overlay(frame, app, t, state.parent, artifacts);
    let parent_area = match state.parent {
        Overlay::Appearance => popup(frame, 58, 29),
        Overlay::PresetEdit => popup(frame, 72, 34),
        Overlay::Recall => popup(frame, 72, 35),
        _ => popup(frame, 38, options.len() as u16 + 5),
    };
    MODAL_SCALE.with(|value| value.set(scale));
    POPUP_OFFSET_X.with(|value| value.set(offset));

    // Borders and vertical padding consume four rows.
    let mut area = popup(frame, 30, (options.len() as u16 + 4).min(12));
    let selected = state.selected.min(options.len().saturating_sub(1));
    let capacity = area.height.saturating_sub(4).max(1) as usize;
    let max_start = options.len().saturating_sub(capacity);
    let start = selected.saturating_sub(capacity / 2).min(max_start);
    let end = (start + capacity).min(options.len());

    let screen = frame.area();
    let composer_anchor =
        if state.kind == crate::app::SelectKind::ReasoningLevel && state.parent == Overlay::None {
            artifacts.composer_reasoning
        } else {
            None
        };
    if let Some(anchor) = composer_anchor {
        area.x = anchor.x.min(screen.right().saturating_sub(area.width));
        // Hover the popup fully above the chat-bar, leaving a one-row gap,
        // instead of dropping it directly on top of the composer.
        area.y = anchor.y.saturating_sub(area.height + 1).max(screen.y);
    } else {
        if parent_area.right().saturating_add(area.width + 1) <= screen.right() {
            area.x = parent_area.right().saturating_add(1);
        } else if parent_area.x >= screen.x.saturating_add(area.width).saturating_add(1) {
            area.x = parent_area.x.saturating_sub(area.width + 1);
        }
        let anchor_y = match state.parent {
            Overlay::Appearance => parent_area
                .y
                .saturating_add(2 + state.parent_selection as u16),
            Overlay::PresetEdit => parent_area.y.saturating_add(match state.kind {
                crate::app::SelectKind::MemoryAccess => 20,
                crate::app::SelectKind::FilesystemAccess => 23,
                crate::app::SelectKind::ComputerAccess => 26,
                _ => 2,
            }),
            Overlay::Recall => parent_area.y.saturating_add(6),
            _ => area.y.saturating_add(2 + (selected - start) as u16),
        };
        area.y = anchor_y
            .saturating_sub(2 + (selected - start) as u16)
            .clamp(screen.y, screen.bottom().saturating_sub(area.height));
    }
    LAST_POPUP_RECT.with(|rect| rect.set(Some(area)));
    frame.render_widget(Clear, area);
    let block = popup_block(title, t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let list_area = inner;
    let items = options[start..end]
        .iter()
        .enumerate()
        .map(|(row, option)| {
            ListItem::new(*option).style(Style::default().bg(
                if hovered(
                    app,
                    Rect::new(list_area.x, list_area.y + row as u16, list_area.width, 1),
                ) {
                    t.surface_high
                } else {
                    t.surface
                },
            ))
        })
        .collect::<Vec<_>>();
    let mut list_state = ListState::default().with_selected(Some(selected - start));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        list_area,
        &mut list_state,
    );
    artifacts.select_options.clear();
    artifacts.select_options.extend((start..end).map(|index| {
        (
            Rect::new(
                list_area.x,
                list_area.y + (index - start) as u16,
                list_area.width,
                1,
            ),
            index,
        )
    }));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
struct ToastLayout {
    rect: Rect,
    heading: String,
    lines: Vec<String>,
    kind: ToastKind,
}

fn toast_kind(message: &str) -> ToastKind {
    let lower = message.to_lowercase();
    if lower.contains("failed") || lower.contains("could not") || lower.contains("error") {
        ToastKind::Error
    } else if lower.contains("warning") || lower.contains("unavailable") || lower.contains("cannot")
    {
        ToastKind::Warning
    } else if lower.contains("saved")
        || lower.contains("copied")
        || lower.contains("completed")
        || lower.contains("enabled")
    {
        ToastKind::Success
    } else {
        ToastKind::Info
    }
}

fn split_display_word(word: &str, width: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut chunk = String::new();
    let mut used = 0;
    for character in word.chars() {
        let character_width = character.width().unwrap_or(0);
        if !chunk.is_empty() && used + character_width > width {
            chunks.push(std::mem::take(&mut chunk));
            used = 0;
        }
        chunk.push(character);
        used += character_width;
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

fn wrap_display_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let required = word.width() + usize::from(!line.is_empty());
            if line.width() + required <= width {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            let mut chunks = split_display_word(word, width);
            if let Some(last) = chunks.pop() {
                lines.extend(chunks);
                line = last;
            }
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn ellipsize_display(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width <= 3 {
        return ".".repeat(width);
    }
    let content_limit = width.saturating_sub(3);
    let mut result = String::new();
    let mut used = 0;
    for character in text.chars() {
        let character_width = character.width().unwrap_or(0);
        if used + character_width > content_limit {
            break;
        }
        result.push(character);
        used += character_width;
    }
    result.push_str("...");
    result
}

fn calculate_toast_layout(area: Rect, message: &str, icons: Icons) -> Option<ToastLayout> {
    if area.width < 5 || area.height < 3 {
        return None;
    }
    let kind = toast_kind(message);
    let (label, icon) = match kind {
        ToastKind::Success => ("OK", icons.success()),
        ToastKind::Info => ("INFO", icons.info()),
        ToastKind::Warning => ("WARN", icons.warning()),
        ToastKind::Error => ("ERROR", icons.error()),
    };
    let heading = icons.decorate(icon, label);
    let maximum_width = area.width.min(64);
    let inner_limit = maximum_width.saturating_sub(4).max(1) as usize;
    let mut lines = wrap_display_text(message, inner_limit);
    let maximum_lines = area.height.saturating_sub(2) as usize;
    if lines.len() > maximum_lines {
        lines.truncate(maximum_lines);
        if let Some(last) = lines.last_mut() {
            *last = ellipsize_display(last, inner_limit);
        }
    }
    let content_width = lines
        .iter()
        .map(|line| line.width())
        .chain(std::iter::once(heading.width().saturating_add(2)))
        .max()
        .unwrap_or(1);
    let width = (content_width as u16 + 4).min(maximum_width).max(5);
    let height = (lines.len() as u16 + 2).min(area.height);
    Some(ToastLayout {
        rect: Rect::new(area.right().saturating_sub(width), area.y, width, height),
        heading,
        lines,
        kind,
    })
}

fn toast_visibility(elapsed: std::time::Duration, animations: crate::theme::AnimationLevel) -> f32 {
    let total = std::time::Duration::from_millis(2800);
    let enter = (elapsed.as_secs_f32() / 0.18).clamp(0.0, 1.0);
    let exit = (total.saturating_sub(elapsed).as_secs_f32() / 0.35).clamp(0.0, 1.0);
    if animations == crate::theme::AnimationLevel::Off {
        1.0
    } else {
        enter.min(exit)
    }
}

fn render_toasts(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let total = std::time::Duration::from_millis(2800);
    let icons = Icons::from_config(&app.theme_config);
    let mut stack_offset = 0.0_f32;
    for notification in &app.notifications {
        let elapsed = notification.shown_at.elapsed();
        if elapsed >= total {
            continue;
        }
        let y = area.y.saturating_add(stack_offset.round() as u16);
        if y >= area.bottom() {
            break;
        }
        let slot = Rect::new(area.x, y, area.width, area.bottom().saturating_sub(y));
        let translated = crate::i18n::notification(app.language, &notification.text);
        let Some(layout) = calculate_toast_layout(slot, &translated, icons) else {
            break;
        };
        let visibility = toast_visibility(elapsed, app.theme_config.animations);
        let slide = ((1.0 - visibility) * layout.rect.width as f32).round() as u16;
        let animated_rect = Rect::new(
            layout.rect.x.saturating_add(slide),
            layout.rect.y,
            layout.rect.width.saturating_sub(slide),
            layout.rect.height,
        );
        if animated_rect.width > 0 {
            render_toast(frame, t, &layout, animated_rect, visibility);
        }
        let gap = layout.rect.height.saturating_add(1) as f32;
        let collapse = if app.theme_config.animations == crate::theme::AnimationLevel::Off {
            1.0
        } else {
            (total.saturating_sub(elapsed).as_secs_f32() / 0.35).clamp(0.0, 1.0)
        };
        stack_offset += gap * collapse;
    }
}

fn render_toast(frame: &mut Frame, t: &Theme, layout: &ToastLayout, area: Rect, visibility: f32) {
    let color = match layout.kind {
        ToastKind::Success => t.accent,
        ToastKind::Info => t.accent,
        ToastKind::Warning | ToastKind::Error => t.user,
    };
    let accent_style = if visibility < 0.45 {
        Style::default().fg(t.muted)
    } else {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.surface_high))
        .title(Line::styled(format!(" {} ", layout.heading), accent_style))
        .style(Style::default().bg(t.surface))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(layout.lines.join("\n")).style(Style::default().fg(t.text).bg(t.surface)),
        inner,
    );
}

fn task_line<'a>(task: &'a crate::app::WorkTask, t: &Theme, icons: Icons) -> Line<'a> {
    let marker = match task.status {
        crate::app::TaskStatus::Pending => icons.task_pending(),
        crate::app::TaskStatus::Active => icons.task_active(),
        crate::app::TaskStatus::Completed => icons.success(),
        crate::app::TaskStatus::Blocked => icons.warning(),
    };
    let mut text = icons.decorate(marker, &task.title);
    if let Some(note) = &task.note {
        text.push_str(&format!(" — {note}"));
    }
    let color = if task.status == crate::app::TaskStatus::Completed {
        t.muted
    } else if task.status == crate::app::TaskStatus::Blocked {
        t.user
    } else {
        t.text
    };
    Line::styled(text, Style::default().fg(color))
}

fn ellipsize(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_owned();
    }
    if width <= 3 {
        return ".".repeat(width);
    }
    format!("{}...", text.chars().take(width - 3).collect::<String>())
}

fn render_tasks(frame: &mut Frame, app: &App, t: &Theme) {
    let icons = Icons::from_config(&app.theme_config);
    let area = popup(frame, 72, (app.chat().tasks.len() as u16 + 7).min(22));
    frame.render_widget(Clear, area);
    let block = popup_block("Work checklist", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let items = app
        .chat()
        .tasks
        .iter()
        .map(|task| ListItem::new(task_line(task, t, icons)))
        .collect::<Vec<_>>();
    let mut state = ListState::default().with_selected(
        (!items.is_empty()).then_some(animated_selection(app).min(items.len().saturating_sub(1))),
    );
    let reserved = u16::from(app.task_editing);
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol(selection_symbol(app))
            .highlight_style(Style::default().bg(t.surface_high)),
        Rect::new(
            inner.x,
            inner.y,
            inner.width,
            inner.height.saturating_sub(reserved),
        ),
        &mut state,
    );
    if app.task_editing {
        frame.render_widget(
            Paragraph::new(format!(
                "Title: {}",
                app.task_input.iter().collect::<String>()
            ))
            .style(Style::default().fg(t.text).bg(t.surface_high)),
            Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
        );
    }
}

fn render_header(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    _compact: bool,
    sidebar: bool,
    _artifacts: &mut RenderArtifacts,
) {
    let title_area = Rect::new(area.x, area.y, area.width, 1);
    let mode_label = if app.chat().work_mode {
        " WORK "
    } else {
        " CHAT "
    };
    let cost = if app.theme_config.show_message_costs
        && app
            .chat()
            .messages
            .iter()
            .any(|message| message.usage.is_some())
    {
        Some(conversation_cost_label(app))
    } else {
        None
    };
    let max_right = area.width.saturating_sub(20) as usize;
    let cost_text = cost
        .as_deref()
        .map(|label| ellipsize_display(label, max_right));
    let separator = "  ·  ";
    let path_space = max_right.saturating_sub(
        cost_text.as_ref().map_or(0, |label| label.width())
            + if cost_text.is_some() {
                separator.width()
            } else {
                0
            },
    );
    let path = app
        .chat()
        .work_mode
        .then(|| app.chat().workspace_root.as_ref())
        .flatten()
        .filter(|_| path_space > 0)
        .map(|root| ellipsize_display(&display_path(root), path_space));
    let right = match (path, cost_text) {
        (Some(path), Some(cost)) => format!("{path}{separator}{cost}"),
        (Some(path), None) => path,
        (None, Some(cost)) => cost,
        (None, None) => String::new(),
    };
    let right_width = right.width() as u16;
    let left_width = area
        .width
        .saturating_sub(right_width + u16::from(right_width > 0));
    let mut title = Vec::new();
    if !sidebar {
        title.insert(
            0,
            Span::styled(
                " RECA ",
                Style::default()
                    .fg(t.background)
                    .bg(t.accent)
                    .add_modifier(Modifier::BOLD),
            ),
        );
    }
    title.push(Span::styled(
        mode_label,
        if app.chat().work_mode {
            Style::default()
                .fg(t.background)
                .bg(t.user)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(t.text)
                .bg(t.surface_high)
                .add_modifier(Modifier::BOLD)
        },
    ));
    let prefix_width = title.iter().map(Span::width).sum::<usize>();
    let preset = app
        .chat()
        .preset_name
        .as_ref()
        .map(|name| format!("  ·  {name}"));
    let preset_width = preset.as_ref().map_or(0, |text| text.width());
    title.push(Span::styled(
        ellipsize_display(
            &format!("  {}", app.chat().title),
            (left_width as usize).saturating_sub(prefix_width + preset_width),
        ),
        Style::default().fg(t.text),
    ));
    if let Some(preset) = preset {
        title.push(Span::styled(preset, Style::default().fg(t.muted)));
    }
    frame.render_widget(
        Paragraph::new(Line::from(title)),
        Rect::new(title_area.x, title_area.y, left_width, 1),
    );
    if right_width > 0 {
        frame.render_widget(
            Paragraph::new(right)
                .alignment(Alignment::Right)
                .style(Style::default().fg(t.muted)),
            Rect::new(
                title_area.right() - right_width,
                title_area.y,
                right_width,
                1,
            ),
        );
    }
    if area.height > 1 {
        frame.render_widget(
            Paragraph::new("─".repeat(area.width as usize)).style(Style::default().fg(
                if app.animations.pulse_target == Some(Overlay::None)
                    && !app.animations.pulse.finished(std::time::Instant::now())
                {
                    t.accent
                } else {
                    t.surface_high
                },
            )),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );
    }
}

fn render_sidebar(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    if app.theme_config.conversation_layout == ConversationLayout::Top {
        render_top_conversations(frame, area, app, t, artifacts);
        return;
    }
    frame.render_widget(Clear, area);
    let icons = Icons::from_config(&app.theme_config);
    artifacts.sidebar_rect = Some(area);
    let border = match app.theme_config.conversation_layout {
        ConversationLayout::Right => Borders::LEFT,
        ConversationLayout::Left => Borders::RIGHT,
        ConversationLayout::Top => Borders::NONE,
    };
    let block = Block::default()
        .borders(border)
        .border_style(Style::default().fg(t.surface_high));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let new_chat = Rect::new(inner.x, inner.y, inner.width, 1);
    frame.render_widget(
        Paragraph::new(icons.decorate(icons.new_chat(), crate::i18n::tr(app.language, "New chat")))
            .style(Style::default().fg(t.text).bg(if hovered(app, new_chat) {
                t.surface_high
            } else {
                t.surface
            })),
        new_chat,
    );
    artifacts.sidebar_new_chat = Some(new_chat);
    let search = Rect::new(inner.x, inner.y + 2, inner.width, 1);
    let query = app.conversation_query.iter().collect::<String>();
    let search_text = if app.sidebar_search_focused {
        format!("Search: {query}▏")
    } else if !query.is_empty() {
        format!("Search: {query}")
    } else {
        "Search chats".to_owned()
    };
    frame.render_widget(
        Paragraph::new(ellipsize_display(
            &icons.decorate(icons.search(), &search_text),
            search.width as usize,
        ))
        .style(
            Style::default()
                .fg(if app.sidebar_search_focused {
                    t.text
                } else {
                    t.muted
                })
                .bg(if app.sidebar_search_focused || hovered(app, search) {
                    t.surface_high
                } else {
                    t.surface
                }),
        ),
        search,
    );
    artifacts.sidebar_search = Some(search);
    let list_top = inner.y + 4;
    let list_height = inner.height.saturating_sub(6);
    let filtered = app.filtered_chat_indices();
    let max_start = filtered
        .len()
        .saturating_sub(list_height.saturating_sub(2) as usize);
    let start = app
        .sidebar_scroll
        .max(
            app.sidebar_selection
                .saturating_sub(list_height.saturating_sub(3) as usize),
        )
        .min(max_start);
    let mut row = 0_u16;
    let mut previous_recent = None;
    for index in filtered.into_iter().skip(start) {
        let recent = app.chat_is_recent(index);
        if app.theme_config.group_conversations_by_age && previous_recent != Some(recent) {
            if row >= list_height {
                break;
            }
            let heading = if recent { "Recents" } else { "Older" };
            frame.render_widget(
                Paragraph::new(format!(" {heading}"))
                    .style(Style::default().fg(t.muted).add_modifier(Modifier::BOLD)),
                Rect::new(inner.x, list_top + row, inner.width, 1),
            );
            row += 1;
            previous_recent = Some(recent);
        }
        if row >= list_height {
            break;
        }
        let chat = &app.chats[index];
        let rect = Rect::new(inner.x, list_top + row, inner.width, 1);
        let marker = conversation_marker(app, index, icons);
        let active = index == app.active_chat
            || hovered(app, rect)
            || (app.sidebar_focused
                && app.filtered_chat_indices().get(app.sidebar_selection) == Some(&index));
        let badge = if app.theme_config.show_conversation_modes {
            if chat.work_mode { " W " } else { " C " }
        } else {
            ""
        };
        let available = (rect.width as usize).saturating_sub(marker.width() + badge.width() + 1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(marker),
                Span::styled(
                    badge,
                    Style::default()
                        .fg(t.background)
                        .bg(if chat.work_mode { t.user } else { t.accent })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::raw(ellipsize_display(&chat.title, available.saturating_sub(1))),
            ]))
            .style(if active {
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.muted)
            }),
            rect,
        );
        artifacts.conversation_regions.push((rect, index));
        row += 1;
    }
    let settings = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    frame.render_widget(
        Paragraph::new(icons.decorate(
            icons.settings(),
            &format!(
                "{}  {}",
                crate::i18n::tr(app.language, "Settings"),
                app.keybinds.label(crate::keybind::Action::Settings)
            ),
        ))
        .style(Style::default().fg(t.muted).bg(if hovered(app, settings) {
            t.surface_high
        } else {
            t.surface
        })),
        settings,
    );
    artifacts.sidebar_settings = Some(settings);
}

fn conversation_marker(app: &App, index: usize, icons: Icons) -> String {
    let chat = &app.chats[index];
    if app.is_chat_thinking(chat.id) {
        let started = if index == app.active_chat {
            app.pending_since
        } else {
            app.runtime(chat.id).and_then(|state| state.pending_since)
        };
        let frame = started.map_or(0, |start| start.elapsed().as_millis() / 90) as usize;
        let spinner = icons.spinner(frame);
        format!("{} ", if spinner.is_empty() { "⠋" } else { spinner })
    } else if app
        .runtime(chat.id)
        .is_some_and(|state| state.completed_while_away)
    {
        "\u{f0fc4} ".into()
    } else if index == app.active_chat {
        "\u{e3e3} ".into()
    } else if chat.favorite {
        icons.decorate(icons.pinned(), " ")
    } else {
        "  ".into()
    }
}

fn render_top_conversations(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    frame.render_widget(Clear, area);
    artifacts.sidebar_rect = Some(area);
    let icons = Icons::from_config(&app.theme_config);
    let block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(Style::default().fg(t.surface_high));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 3 {
        return;
    }
    let new_chat = Rect::new(inner.x, inner.y, inner.width, 1);
    frame.render_widget(
        Paragraph::new(icons.decorate(icons.new_chat(), crate::i18n::tr(app.language, "New chat")))
            .style(Style::default().fg(t.text).bg(if hovered(app, new_chat) {
                t.surface_high
            } else {
                t.surface
            })),
        new_chat,
    );
    artifacts.sidebar_new_chat = Some(new_chat);
    let query = app.conversation_query.iter().collect::<String>();
    let search_text = if app.sidebar_search_focused {
        format!("Search: {query}▏")
    } else if !query.is_empty() {
        format!("Search: {query}")
    } else {
        "Search chats".into()
    };
    let search = Rect::new(inner.x, inner.y + 1, inner.width, 1);
    frame.render_widget(
        Paragraph::new(icons.decorate(icons.search(), &search_text)).style(
            Style::default().fg(t.muted).bg(if hovered(app, search) {
                t.surface_high
            } else {
                t.surface
            }),
        ),
        search,
    );
    artifacts.sidebar_search = Some(search);
    let settings = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    frame.render_widget(
        Paragraph::new(icons.decorate(icons.settings(), crate::i18n::tr(app.language, "Settings")))
            .style(Style::default().fg(t.muted).bg(if hovered(app, settings) {
                t.surface_high
            } else {
                t.surface
            })),
        settings,
    );
    artifacts.sidebar_settings = Some(settings);
    let filtered = app.filtered_chat_indices();
    let start = app
        .sidebar_scroll
        .max(
            app.sidebar_selection
                .saturating_sub((inner.width / 22).max(1) as usize),
        )
        .min(filtered.len().saturating_sub(1));
    let indices = &filtered[start..];
    if app.theme_config.group_conversations_by_age {
        for (recent, heading, offset) in [(true, "Recents", 2), (false, "Older", 4)] {
            let heading_y = inner.y + offset;
            if heading_y + 1 >= settings.y {
                continue;
            }
            frame.render_widget(
                Paragraph::new(heading)
                    .style(Style::default().fg(t.muted).add_modifier(Modifier::BOLD)),
                Rect::new(inner.x, heading_y, inner.width, 1),
            );
            render_top_tab_row(
                frame,
                Rect::new(inner.x, heading_y + 1, inner.width, 1),
                app,
                t,
                artifacts,
                &indices
                    .iter()
                    .copied()
                    .filter(|index| app.chat_is_recent(*index) == recent)
                    .collect::<Vec<_>>(),
            );
        }
    } else {
        for (row, chunk) in indices
            .chunks((inner.width as usize / 22).max(1))
            .enumerate()
        {
            let y = inner.y + 2 + row as u16;
            if y >= settings.y {
                break;
            }
            render_top_tab_row(
                frame,
                Rect::new(inner.x, y, inner.width, 1),
                app,
                t,
                artifacts,
                chunk,
            );
        }
    }
}

fn render_top_tab_row(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
    indices: &[usize],
) {
    let icons = Icons::from_config(&app.theme_config);
    let mut x = area.x;
    for &index in indices {
        if x >= area.right() {
            break;
        }
        let width = 22.min(area.right().saturating_sub(x));
        let rect = Rect::new(x, area.y, width, 1);
        let chat = &app.chats[index];
        let marker = conversation_marker(app, index, icons);
        let badge = if app.theme_config.show_conversation_modes {
            if chat.work_mode { "W " } else { "C " }
        } else {
            ""
        };
        let title = ellipsize_display(
            &chat.title,
            width.saturating_sub((marker.width() + badge.width() + 1) as u16) as usize,
        );
        let active = index == app.active_chat
            || hovered(app, rect)
            || (app.sidebar_focused
                && app.filtered_chat_indices().get(app.sidebar_selection) == Some(&index));
        frame.render_widget(
            Paragraph::new(format!(" {marker}{badge}{title}")).style(
                Style::default()
                    .fg(if active { t.text } else { t.muted })
                    .bg(if active { t.surface_high } else { t.surface }),
            ),
            rect,
        );
        artifacts.conversation_regions.push((rect, index));
        x = x.saturating_add(width + 1);
    }
}

fn render_conversation(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let now = std::time::Instant::now();
    let progress = app.animations.conversation.value(now);
    if let Some(previous) = &app.animations.previous_chat
        && !app.animations.conversation.finished(now)
    {
        let distance = area.width.min(8) as f32;
        let direction = app.animations.conversation_direction;
        let old_shift = (direction * -progress * distance).round() as i16;
        let new_shift = (direction * (1.0 - progress) * distance).round() as i16;
        let shifted = |offset: i16| {
            let amount = offset.unsigned_abs().min(area.width.saturating_sub(1));
            let x = area.x.saturating_add(if offset > 0 { amount } else { 0 });
            Rect::new(x, area.y, area.width.saturating_sub(amount), area.height)
        };
        let mut discarded = RenderArtifacts::default();
        render_conversation_content(
            frame,
            shifted(old_shift),
            app,
            previous,
            false,
            app.animations.previous_chat_scroll,
            t,
            &mut discarded,
        );
        render_conversation_content(
            frame,
            shifted(new_shift),
            app,
            app.chat(),
            true,
            app.scroll,
            t,
            &mut discarded,
        );
        artifacts.image_placements.clear();
        artifacts.code_regions.clear();
        return;
    }
    render_conversation_content(frame, area, app, app.chat(), true, app.scroll, t, artifacts);
}

#[allow(clippy::too_many_arguments)]
fn render_conversation_content(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    chat: &crate::app::Chat,
    live: bool,
    chat_scroll: u16,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(t.background)),
        area,
    );
    if chat.messages.is_empty() && (!live || !app.is_thinking()) {
        let welcome = Layout::vertical([
            Constraint::Fill(2),
            Constraint::Length(4),
            Constraint::Fill(3),
        ])
        .split(area)[1];
        frame.render_widget(
            Paragraph::new(Text::from(vec![
                Line::styled(
                    "Welcome to RECA",
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Line::from(""),
                Line::styled(
                    crate::i18n::tr(app.language, "What would you like to explore today?"),
                    Style::default().fg(t.muted),
                ),
            ]))
            .alignment(Alignment::Center),
            welcome,
        );
        return;
    }
    let mut lines = Vec::new();
    let inner = area.inner(Margin {
        horizontal: 1,
        vertical: 0,
    });
    let mut image_rows = Vec::new();
    let mut audio_rows = Vec::new();
    let mut code_rows = Vec::new();
    let mut assistant_rows = Vec::new();
    let mut selectable_rows = Vec::new();
    let mut work_mode_proposal_buttons = Vec::new();
    let mut web_source_rows = Vec::new();
    let mut code_block_index = 0;
    for (message_index, message) in chat.messages.iter().enumerate() {
        let message_start = lines.len();
        let assistant_start = assistant_rows.len();
        let (label, color) = match message.role {
            Role::User => (crate::i18n::tr(app.language, "You"), t.user),
            Role::Assistant => ("RECA", t.accent),
        };
        lines.push(Line::styled(
            label,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
        if message.used_multimedia_fallback {
            lines.push(Line::styled(
                format!(
                    "  Handled by multimedia fallback: {}",
                    message
                        .handled_by_model
                        .as_deref()
                        .unwrap_or("configured fallback")
                ),
                Style::default().fg(t.user).add_modifier(Modifier::BOLD),
            ));
        }
        for attachment in &message.attachments {
            match attachment.kind {
                crate::app::AttachmentKind::Audio => {
                    let logical_y = rendered_lines_height(&lines, inner.width);
                    lines.extend(audio_attachment_lines(attachment, app, t, inner.width));
                    let logical_end = rendered_lines_height(&lines, inner.width);
                    audio_rows.push((attachment.id, logical_y, logical_end));
                }
                crate::app::AttachmentKind::Image => {
                    lines.push(attachment_line(
                        attachment,
                        t,
                        Icons::from_config(&app.theme_config),
                        app.theme_config.cost_currency,
                    ));
                    let (width, height) = image_cell_size(
                        attachment,
                        inner.width.saturating_sub(4).min(50),
                        12,
                        artifacts.cell_size,
                    );
                    let logical_y = rendered_lines_height(&lines, inner.width);
                    image_rows.push((
                        message.id,
                        attachment.clone(),
                        logical_y,
                        width,
                        height,
                        message.role == Role::User && app.theme_config.user_messages_right,
                    ));
                    lines.extend((0..height).map(|_| Line::from("")));
                }
                crate::app::AttachmentKind::Text => lines.push(attachment_line(
                    attachment,
                    t,
                    Icons::from_config(&app.theme_config),
                    app.theme_config.cost_currency,
                )),
            }
        }
        match message.role {
            Role::User => {
                for line in message.body.lines() {
                    let logical = rendered_lines_height(&lines, inner.width);
                    let text = format!("  {line}");
                    for (offset, row) in wrap_display_rows(&text, inner.width as usize)
                        .into_iter()
                        .enumerate()
                    {
                        selectable_rows.push((
                            logical + offset,
                            row,
                            message_index,
                            app.theme_config.user_messages_right,
                        ));
                    }
                    lines.push(Line::styled(text, Style::default().fg(t.text)));
                }
            }
            Role::Assistant => {
                if chat.reasoning_visible && !message.reasoning.is_empty() {
                    lines.push(Line::styled(
                        crate::i18n::tr(app.language, "Reasoning"),
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                    ));
                    lines.extend(render_reasoning(
                        &message.reasoning,
                        area.width.saturating_sub(4) as usize,
                        t,
                    ));
                    lines.push(Line::styled("└─", Style::default().fg(t.accent)));
                    lines.push(Line::from(""));
                }
                if message.response_parts.is_empty() {
                    append_response_markdown(
                        &mut lines,
                        &message.body,
                        t,
                        inner.width,
                        &mut code_rows,
                        &mut code_block_index,
                        &mut assistant_rows,
                    );
                } else {
                    let mut part_index = 0;
                    while part_index < message.response_parts.len() {
                        match &message.response_parts[part_index] {
                            crate::app::ResponsePart::Text(text) => append_response_markdown(
                                &mut lines,
                                text,
                                t,
                                inner.width,
                                &mut code_rows,
                                &mut code_block_index,
                                &mut assistant_rows,
                            ),
                            crate::app::ResponsePart::Tool(_) => {}
                            crate::app::ResponsePart::WorkTool(activity) => append_web_activity(
                                &mut lines,
                                &mut web_source_rows,
                                activity,
                                inner.width,
                                t,
                            ),
                            crate::app::ResponsePart::WorkSeparator(elapsed_ms) => {
                                if chat.work_mode {
                                    append_work_separator(
                                        &mut lines,
                                        *elapsed_ms,
                                        inner.width as usize,
                                        t,
                                    );
                                }
                            }
                            crate::app::ResponsePart::WorkModeProposal => {
                                if !chat.work_mode {
                                    let path = chat
                                        .workspace_root
                                        .clone()
                                        .or_else(|| std::env::current_dir().ok())
                                        .unwrap_or_default()
                                        .display()
                                        .to_string();
                                    append_work_mode_proposal(
                                        &mut lines,
                                        inner.width,
                                        &path,
                                        t,
                                        &mut work_mode_proposal_buttons,
                                    );
                                }
                            }
                            crate::app::ResponsePart::WorkModeProposalFor(path) => {
                                if !chat.work_mode {
                                    append_work_mode_proposal(
                                        &mut lines,
                                        inner.width,
                                        path,
                                        t,
                                        &mut work_mode_proposal_buttons,
                                    );
                                }
                            }
                        }
                        part_index += 1;
                    }
                }
                if app.theme_config.message_info {
                    let mut details = Vec::new();
                    if let Some(elapsed_ms) = message.response_time_ms {
                        details.push(format!("Response {:.1}s", elapsed_ms as f64 / 1000.0));
                    }
                    if app.theme_config.show_message_costs
                        && let Some(usage) = message.usage
                    {
                        details.push(usage_cost_label(usage, app.theme_config.cost_currency));
                    }
                    if !details.is_empty() {
                        lines.push(Line::styled(
                            details.join(" · "),
                            Style::default().fg(t.muted),
                        ));
                    }
                }
            }
        }
        selectable_rows.extend(
            assistant_rows[assistant_start..]
                .iter()
                .map(|(logical, text)| (*logical, text.clone(), message_index, false)),
        );
        if message.role == Role::User && app.theme_config.user_messages_right {
            for line in &mut lines[message_start..] {
                line.alignment = Some(Alignment::Right);
            }
        }
        lines.push(Line::from(""));
    }
    if live && app.is_thinking() {
        if chat.reasoning_visible {
            if let Some(state) = app.active_runtime() {
                lines.extend(render_reasoning(
                    &state.streaming_reasoning,
                    inner.width as usize,
                    t,
                ));
            }
        }
        let mut activity = vec![Span::styled(
            "RECA  ",
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        )];
        activity.extend(animated_status_spans(app, t));
        lines.push(Line::from(activity));
        if app.is_generating_media() {
            lines.extend(media_generation_indicator_lines(app, t, inner.width));
        }
        if let Some(status) = &app.rate_limit_status
            && !status.is_empty()
        {
            lines.push(Line::styled(
                format!(
                    "  {}",
                    Icons::from_config(&app.theme_config)
                        .decorate(Icons::from_config(&app.theme_config).wait(), status)
                ),
                Style::default().fg(t.user).add_modifier(Modifier::BOLD),
            ));
        }
        let mut part_index = 0;
        while part_index < app.stream_parts.len() {
            match &app.stream_parts[part_index] {
                crate::app::ResponsePart::Text(text) => {
                    lines.extend(markdown::render_structured(text, t, inner.width).lines)
                }
                crate::app::ResponsePart::Tool(_) => {}
                crate::app::ResponsePart::WorkTool(activity) => {
                    append_web_activity(&mut lines, &mut web_source_rows, activity, inner.width, t)
                }
                crate::app::ResponsePart::WorkSeparator(elapsed_ms) => {
                    if chat.work_mode {
                        append_work_separator(&mut lines, *elapsed_ms, inner.width as usize, t);
                    }
                }
                crate::app::ResponsePart::WorkModeProposal => {
                    if !chat.work_mode {
                        let path = chat
                            .workspace_root
                            .clone()
                            .or_else(|| std::env::current_dir().ok())
                            .unwrap_or_default()
                            .display()
                            .to_string();
                        append_work_mode_proposal(
                            &mut lines,
                            inner.width,
                            &path,
                            t,
                            &mut work_mode_proposal_buttons,
                        );
                    }
                }
                crate::app::ResponsePart::WorkModeProposalFor(path) => {
                    if !chat.work_mode {
                        append_work_mode_proposal(
                            &mut lines,
                            inner.width,
                            path,
                            t,
                            &mut work_mode_proposal_buttons,
                        );
                    }
                }
            }
            part_index += 1;
        }
        if app.stream_parts.is_empty() && !app.streaming_body.is_empty() {
            lines.extend(markdown::render_structured(&app.streaming_body, t, inner.width).lines);
        }
    }
    if live && let Some(error) = &app.last_error {
        lines.push(Line::styled(
            format!("Request failed: {error}"),
            Style::default().fg(t.user).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            format!(
                "{} retry · {} edit message",
                app.keybinds.label(crate::keybind::Action::Retry),
                app.keybinds.label(crate::keybind::Action::EditMessage)
            ),
            Style::default().fg(t.muted),
        ));
    }
    let rendered_height = rendered_lines_height(&lines, inner.width);
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let scroll = if live {
        artifacts.conversation_height = rendered_height;
        artifacts.conversation_viewport_height = inner.height as usize;
        app.conversation_scroll_top(rendered_height, inner.height as usize)
    } else {
        rendered_height
            .saturating_sub(inner.height as usize)
            .saturating_sub(chat_scroll as usize)
    };
    frame.render_widget(paragraph.scroll((scroll as u16, 0)), inner);
    for (row, url) in web_source_rows {
        if row >= scroll && row < scroll + inner.height as usize {
            artifacts.web_source_regions.push((
                Rect::new(inner.x, inner.y + (row - scroll) as u16, inner.width, 1),
                url,
            ));
        }
    }
    for (logical, text, message_index, right_aligned) in selectable_rows {
        if logical >= scroll && logical < scroll + inner.height as usize {
            let text_width = text.width().min(inner.width as usize) as u16;
            let rect = Rect::new(
                if right_aligned {
                    inner.right().saturating_sub(text_width)
                } else {
                    inner.x
                },
                inner.y + (logical - scroll) as u16,
                if right_aligned {
                    text_width
                } else {
                    inner.width
                },
                1,
            );
            let index = artifacts.conversation_text_rows.len();
            let whole_message = app.text_selection_whole_message == Some(message_index);
            let selected_range = app
                .text_selection_anchor
                .zip(app.text_selection_current)
                .is_some_and(|(a, b)| (a.0.min(b.0)..=a.0.max(b.0)).contains(&index));
            if whole_message || selected_range {
                let (from, to) = if whole_message {
                    (0, text.width())
                } else {
                    let (Some(a), Some(b)) =
                        (app.text_selection_anchor, app.text_selection_current)
                    else {
                        continue;
                    };
                    let (start, end) = if a <= b { (a, b) } else { (b, a) };
                    (
                        if index == start.0 { start.1 } else { 0 },
                        if index == end.0 { end.1 } else { text.width() },
                    )
                };
                let (before, selected, after) = split_display_range(&text, from, to);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::raw(before),
                        Span::styled(selected, Style::default().fg(t.background).bg(t.accent)),
                        Span::raw(after),
                    ])),
                    rect,
                );
            }
            artifacts.conversation_text_rows.push(SelectableTextRow {
                rect,
                text,
                message_index,
            });
        }
    }
    if live
        && app
            .active_runtime()
            .is_some_and(|state| state.unseen_output)
    {
        let label = " new messages ↓ ";
        let width = label.width() as u16;
        let rect = Rect::new(
            inner.right().saturating_sub(width + 1),
            inner.bottom().saturating_sub(1),
            width,
            1,
        );
        frame.render_widget(
            Paragraph::new(label).style(
                Style::default()
                    .fg(t.background)
                    .bg(t.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            rect,
        );
        artifacts.jump_to_bottom = Some(rect);
    }
    for (message_id, attachment, logical_y, width, height, align_right) in image_rows {
        if let Some(mut rect) = scrolled_image_rect(inner, logical_y, width, height, scroll) {
            if align_right {
                rect.x = inner.right().saturating_sub(rect.width);
            }
            artifacts.image_placements.push(ImagePlacement {
                attachment,
                message_id: Some(message_id),
                rect,
                cell_size: artifacts.cell_size,
                viewport: inner,
                scroll,
            });
        }
    }
    for (attachment_id, logical_y, logical_end) in audio_rows {
        if let Some(rect) = visible_block_rect(inner, logical_y, logical_end, scroll) {
            artifacts.audio_regions.push((rect, attachment_id));
        }
    }
    for (logical_y, x_offset, width, height, path) in work_mode_proposal_buttons {
        if logical_y >= scroll && logical_y + height as usize <= scroll + inner.height as usize {
            let rect = Rect::new(
                inner.x.saturating_add(x_offset),
                inner.y + (logical_y - scroll) as u16,
                width.min(inner.width.saturating_sub(x_offset)),
                height,
            );
            if rect.width > 0 {
                let label = work_mode_switch_label(rect.width as usize);
                if height == 1 {
                    let style = if hovered(app, rect) {
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD)
                    };
                    frame.render_widget(Paragraph::new(label).style(style), rect);
                } else {
                    frame.render_widget(
                        Paragraph::new(work_mode_button_lines(
                            rect.width as usize,
                            &label,
                            hovered(app, rect),
                            t,
                        )),
                        rect,
                    );
                }
                artifacts.work_mode_switches.push((rect, path));
            }
        }
    }
    for (block_index, logical_y, logical_end, language) in code_rows {
        if let Some(rect) = visible_block_rect(inner, logical_y, logical_end, scroll) {
            if logical_y >= scroll {
                let label = if language.is_empty() {
                    "code"
                } else {
                    &language
                };
                let actions_x = rect.x.saturating_add(4 + label.width() as u16);
                for (action, (offset, width)) in [(0, (0, 6)), (1, (7, 10)), (2, (18, 5))] {
                    if action == 2 && !markdown::is_runnable_language(&language) {
                        continue;
                    }
                    let action_rect = Rect::new(actions_x + offset, rect.y, width, 1);
                    if action_rect.right() <= inner.right() {
                        if hovered(app, action_rect) {
                            let label = match action {
                                0 => "[Copy]",
                                1 => "[Save as…]",
                                _ => "[Run]",
                            };
                            frame.render_widget(
                                Paragraph::new(label).style(
                                    Style::default()
                                        .fg(t.text)
                                        .bg(t.surface_high)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                action_rect,
                            );
                        }
                        artifacts.code_regions.push(CodeRegion {
                            rect: action_rect,
                            block_index,
                            action: Some(action),
                        });
                    }
                }
            }
            artifacts.code_regions.push(CodeRegion {
                rect,
                block_index,
                action: None,
            });
        }
    }
}

fn activity_label(app: &App) -> String {
    let icons = Icons::from_config(&app.theme_config);
    let status = app.agent_activity.as_deref().unwrap_or("Thinking…");
    let base = status.trim_end_matches(['…', '.']);
    match app.theme_config.animations {
        crate::theme::AnimationLevel::Off => status.to_owned(),
        crate::theme::AnimationLevel::Reduced => {
            let frame = app
                .pending_since
                .map_or(0, |started| started.elapsed().as_millis() / 240)
                as usize
                % 3;
            format!("{base}{}", ".".repeat(frame + 1))
        }
        crate::theme::AnimationLevel::Full => {
            let frame = app
                .pending_since
                .map_or(0, |started| started.elapsed().as_millis() / 90)
                as usize;
            let spinner = icons.spinner(frame);
            if spinner.is_empty() {
                base.to_owned()
            } else {
                format!("{base} {spinner}")
            }
        }
    }
}

fn animated_status_spans<'a>(app: &App, t: &Theme) -> Vec<Span<'a>> {
    let label = activity_label(app);
    let chars = label.chars().collect::<Vec<_>>();
    match app.theme_config.animations {
        crate::theme::AnimationLevel::Off => {
            vec![Span::styled(label, Style::default().fg(t.muted))]
        }
        crate::theme::AnimationLevel::Reduced => {
            let bright = app
                .pending_since
                .is_some_and(|start| (start.elapsed().as_millis() / 450) % 2 == 0);
            vec![Span::styled(
                label,
                Style::default().fg(if bright { t.accent } else { t.muted }),
            )]
        }
        crate::theme::AnimationLevel::Full => {
            let head = sliding_gradient_head(app.pending_since, chars.len() as f32);
            chars
                .into_iter()
                .enumerate()
                .map(|(index, ch)| {
                    let strength = sliding_gradient_strength(index as f32, head);
                    let peak = blend_color(t.accent, t.user, 0.5);
                    Span::styled(
                        ch.to_string(),
                        Style::default().fg(blend_color(t.muted, peak, strength)),
                    )
                })
                .collect()
        }
    }
}

fn sliding_gradient_head(started: Option<std::time::Instant>, extent: f32) -> f32 {
    let cycle = (extent + 8.0).max(1.0);
    started.map_or(-4.0, |start| {
        (start.elapsed().as_secs_f32() / 0.14) % cycle - 4.0
    })
}

fn sliding_gradient_strength(position: f32, head: f32) -> f32 {
    let distance = (position - head).abs();
    let linear = (1.0 - distance / 3.5).clamp(0.0, 1.0);
    linear * linear * (3.0 - 2.0 * linear)
}

fn media_generation_indicator_lines(
    app: &App,
    t: &Theme,
    available_width: u16,
) -> Vec<Line<'static>> {
    let outer_width = available_width.saturating_sub(4).min(48);
    if outer_width < 6 {
        return Vec::new();
    }
    let interior_width = outer_width.saturating_sub(2);
    let interior_height = 6_u16;
    let border = Style::default().fg(t.surface_high);
    let mut lines = Vec::with_capacity(usize::from(interior_height) + 2);
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("╭{}╮", "─".repeat(interior_width as usize)), border),
    ]));

    let diagonal_extent = f32::from(interior_width.saturating_sub(1))
        + f32::from(interior_height.saturating_sub(1)) * 2.0;
    let started = app.media_generation_started_at();
    let head = sliding_gradient_head(started, diagonal_extent);
    let reduced_bright = started.is_some_and(|start| (start.elapsed().as_millis() / 450) % 2 == 0);
    for y in 0..interior_height {
        let mut spans = Vec::with_capacity(usize::from(interior_width) + 3);
        spans.push(Span::raw("  "));
        spans.push(Span::styled("│", border));
        for x in 0..interior_width {
            let strength = match app.theme_config.animations {
                crate::theme::AnimationLevel::Off => 0.0,
                crate::theme::AnimationLevel::Reduced => {
                    if reduced_bright {
                        0.28
                    } else {
                        0.12
                    }
                }
                crate::theme::AnimationLevel::Full => {
                    sliding_gradient_strength(f32::from(x) + f32::from(y) * 2.0, head)
                }
            };
            spans.push(Span::styled(
                " ",
                Style::default().bg(blend_color(t.surface_high, t.accent, strength)),
            ));
        }
        spans.push(Span::styled("│", border));
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("╰{}╯", "─".repeat(interior_width as usize)), border),
    ]));
    lines
}

fn blend_color(
    from: ratatui::style::Color,
    to: ratatui::style::Color,
    amount: f32,
) -> ratatui::style::Color {
    match (from, to) {
        (ratatui::style::Color::Rgb(fr, fg, fb), ratatui::style::Color::Rgb(tr, tg, tb)) => {
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount).round() as u8;
            ratatui::style::Color::Rgb(mix(fr, tr), mix(fg, tg), mix(fb, tb))
        }
        _ if amount >= 0.5 => to,
        _ => from,
    }
}

fn split_display_range(text: &str, start: usize, end: usize) -> (String, String, String) {
    let mut before = String::new();
    let mut selected = String::new();
    let mut after = String::new();
    let mut column = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if column + width <= start {
            before.push(ch);
        } else if column < end {
            selected.push(ch);
        } else {
            after.push(ch);
        }
        column += width;
    }
    (before, selected, after)
}

fn append_response_markdown<'a>(
    lines: &mut Vec<Line<'a>>,
    source: &str,
    theme: &Theme,
    width: u16,
    code_rows: &mut Vec<(usize, usize, usize, String)>,
    code_block_index: &mut usize,
    assistant_rows: &mut Vec<(usize, String)>,
) {
    let rendered = markdown::render_structured(source, theme, width);
    let prefix_height = rendered_lines_height(lines, width);
    for block in &rendered.code_blocks {
        let relative = rendered_lines_height(&rendered.lines[..block.start_line], width);
        let end_relative = rendered_lines_height(&rendered.lines[..block.end_line], width);
        code_rows.push((
            *code_block_index,
            prefix_height + relative,
            prefix_height + end_relative,
            block.language.clone(),
        ));
        *code_block_index += 1;
    }
    let mut logical = prefix_height;
    for line in &rendered.lines {
        let text = line.to_string();
        let wrapped = wrap_display_rows(&text, width as usize);
        for row in wrapped {
            assistant_rows.push((logical, row));
            logical += 1;
        }
    }
    lines.extend(rendered.lines);
}

fn wrap_display_rows(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![];
    }
    let mut rows = Vec::new();
    let mut row = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if row.width() + w > width && !row.is_empty() {
            rows.push(std::mem::take(&mut row));
        }
        row.push(ch);
    }
    rows.push(row);
    rows
}

fn append_work_mode_proposal<'a>(
    lines: &mut Vec<Line<'a>>,
    width: u16,
    path: &str,
    theme: &Theme,
    buttons: &mut Vec<(usize, u16, u16, u16, String)>,
) {
    if lines
        .last()
        .is_some_and(|line| !line.to_string().is_empty())
    {
        lines.push(Line::from(""));
    }
    let start = rendered_lines_height(lines, width);
    let outer_width = width.saturating_sub(4).min(72) as usize;
    if outer_width < 18 {
        let label = ellipsize_display(&format!("Work: {path}"), width.saturating_sub(2) as usize);
        lines.push(Line::styled(
            format!("  {label}"),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ));
        buttons.push((start, 2, width.saturating_sub(2), 1, path.to_owned()));
        return;
    }

    let content_width = outer_width.saturating_sub(4);
    let title = ellipsize_display(&format!("Switch to Work Mode for: {path}"), content_width);
    lines.push(Line::styled(
        format!("  ╭{}╮", "─".repeat(outer_width.saturating_sub(2))),
        Style::default().fg(theme.muted),
    ));
    lines.push(Line::from(vec![
        Span::styled("  │ ", Style::default().fg(theme.muted)),
        Span::styled(
            pad_display(&title, content_width),
            Style::default().fg(theme.text),
        ),
        Span::styled(" │", Style::default().fg(theme.muted)),
    ]));
    lines.push(Line::styled(
        format!("  │{}│", " ".repeat(outer_width.saturating_sub(2))),
        Style::default().fg(theme.muted),
    ));
    let button_width = 14.min(outer_width.saturating_sub(4));
    let button_x = (outer_width.saturating_sub(button_width)) / 2;
    let left_gap = button_x.saturating_sub(1);
    let right_gap = outer_width.saturating_sub(button_x + button_width + 1);
    let label = work_mode_switch_label(button_width);
    for button_line in work_mode_button_lines(button_width, &label, false, theme) {
        let mut spans = vec![
            Span::styled("  │", Style::default().fg(theme.muted)),
            Span::raw(" ".repeat(left_gap)),
        ];
        spans.extend(button_line.spans);
        spans.push(Span::raw(" ".repeat(right_gap)));
        spans.push(Span::styled("│", Style::default().fg(theme.muted)));
        lines.push(Line::from(spans));
    }
    lines.push(Line::styled(
        format!("  ╰{}╯", "─".repeat(outer_width.saturating_sub(2))),
        Style::default().fg(theme.muted),
    ));
    buttons.push((
        start + 3,
        (2 + button_x) as u16,
        button_width as u16,
        3,
        path.to_owned(),
    ));
}

fn work_mode_switch_label(width: usize) -> String {
    ellipsize_display("Switch", width.saturating_sub(4))
}

fn work_mode_button_lines(
    width: usize,
    label: &str,
    hovered: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if width < 3 {
        return vec![Line::from(ellipsize_display(label, width))];
    }
    let content_width = width - 2;
    let label = ellipsize_display(label, content_width);
    let left = content_width.saturating_sub(label.width()) / 2;
    let centered = format!(
        "{}{}{}",
        " ".repeat(left),
        label,
        " ".repeat(content_width.saturating_sub(left + label.width()))
    );
    let border = Style::default().fg(if hovered { theme.accent } else { theme.muted });
    let label_style = Style::default().fg(theme.text).add_modifier(Modifier::BOLD);
    vec![
        Line::styled(format!("╭{}╮", "─".repeat(content_width)), border),
        Line::from(vec![
            Span::styled("│", border),
            Span::styled(centered, label_style),
            Span::styled("│", border),
        ]),
        Line::styled(format!("╰{}╯", "─".repeat(content_width)), border),
    ]
}

fn append_work_separator(lines: &mut Vec<Line<'_>>, elapsed_ms: u64, width: usize, theme: &Theme) {
    let label = format!(" Worked for {} ", format_work_duration(elapsed_ms));
    if label.width() >= width {
        lines.push(Line::styled(
            ellipsize_display(label.trim(), width),
            Style::default().fg(theme.muted),
        ));
        return;
    }
    let remaining = width - label.width();
    let left = remaining / 2;
    let right = remaining - left;
    lines.push(Line::from(vec![
        Span::styled("─".repeat(left), Style::default().fg(theme.surface_high)),
        Span::styled(label, Style::default().fg(theme.muted)),
        Span::styled("─".repeat(right), Style::default().fg(theme.surface_high)),
    ]));
}

fn format_work_duration(elapsed_ms: u64) -> String {
    let seconds = elapsed_ms.div_ceil(1_000).max(1);
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {}s", seconds / 60, seconds % 60)
    }
}

fn visible_block_rect(
    viewport: Rect,
    logical_y: usize,
    logical_end: usize,
    scroll: usize,
) -> Option<Rect> {
    let visible_start = logical_y.max(scroll);
    let visible_end = logical_end.min(scroll + viewport.height as usize);
    if visible_start >= visible_end {
        return None;
    }
    Some(Rect::new(
        viewport.x,
        viewport.y + (visible_start - scroll) as u16,
        viewport.width,
        (visible_end - visible_start) as u16,
    ))
}

fn scrolled_image_rect(
    viewport: Rect,
    logical_y: usize,
    width: u16,
    height: u16,
    scroll: usize,
) -> Option<Rect> {
    if logical_y < scroll || logical_y + height as usize > scroll + viewport.height as usize {
        return None;
    }
    let width = width.min(viewport.width.saturating_sub(2));
    if width == 0 || height == 0 {
        return None;
    }
    Some(Rect::new(
        viewport.x + 2,
        viewport.y + (logical_y - scroll) as u16,
        width,
        height,
    ))
}

fn rendered_lines_height(lines: &[Line<'_>], width: u16) -> usize {
    Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(width.max(1))
}

fn render_reasoning(body: &str, width: usize, t: &Theme) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut output = Vec::new();
    for line in markdown::render(body, t).lines {
        let plain = line.to_string();
        let wrapped = textwrap::wrap(&plain, width);
        if wrapped.is_empty() {
            output.push(Line::from(Span::styled(
                "│ ",
                Style::default().fg(t.accent),
            )));
            continue;
        }
        for part in wrapped {
            output.push(
                Line::from(vec![
                    Span::styled("│ ", Style::default().fg(t.accent)),
                    Span::styled(part.into_owned(), Style::default().fg(t.text)),
                ])
                .style(Style::default().bg(t.surface_high)),
            );
        }
    }
    output
}

fn visual_cursor(input: &[char], cursor: usize, width: usize) -> (usize, usize) {
    visual_positions(input, width)[cursor.min(input.len())]
}

fn visual_positions(input: &[char], width: usize) -> Vec<(usize, usize)> {
    let mut row = 0;
    let mut column = 0;
    let width = width.max(1);
    let mut positions = Vec::with_capacity(input.len() + 1);
    for (index, c) in input.iter().enumerate() {
        if !c.is_whitespace() && (index == 0 || input[index - 1].is_whitespace()) && column > 0 {
            let word_width = input[index..]
                .iter()
                .take_while(|character| !character.is_whitespace())
                .map(|character| character.width().unwrap_or(0))
                .sum::<usize>();
            if word_width <= width && column + word_width > width {
                row += 1;
                column = 0;
            }
        }
        positions.push((row, column));
        if *c == '\n' {
            row += 1;
            column = 0;
            continue;
        }
        let size = c.width().unwrap_or(0);
        if column + size > width {
            row += 1;
            column = 0;
        }
        column += size;
        if column >= width && input.get(index + 1) != Some(&'\n') {
            row += 1;
            column = 0;
        }
    }
    positions.push((row, column));
    positions
}
#[cfg(test)]
fn soft_wrap_input(input: &[char], width: usize) -> String {
    let positions = visual_positions(input, width);
    let mut output = String::new();
    for (index, c) in input.iter().enumerate() {
        if index > 0 && *c != '\n' && positions[index].0 > positions[index - 1].0 {
            output.push('\n');
        }
        output.push(*c);
    }
    if positions[input.len()].0 > positions[input.len().saturating_sub(1)].0
        && input.last() != Some(&'\n')
    {
        output.push('\n');
    }
    output
}
fn styled_editor_text(
    input: &[char],
    selection: Option<std::ops::Range<usize>>,
    width: usize,
    normal: Style,
    selected: Style,
) -> Text<'static> {
    let positions = visual_positions(input, width);
    let mut lines = Vec::new();
    let mut spans = Vec::new();
    let mut row = 0;
    for (index, character) in input.iter().enumerate() {
        while row < positions[index].0 {
            lines.push(Line::from(std::mem::take(&mut spans)));
            row += 1;
        }
        if *character == '\n' {
            lines.push(Line::from(std::mem::take(&mut spans)));
            row += 1;
            continue;
        }
        let style = if selection
            .as_ref()
            .is_some_and(|range| range.contains(&index))
        {
            selected
        } else {
            normal
        };
        spans.push(Span::styled(character.to_string(), style));
    }
    if !spans.is_empty() || lines.is_empty() {
        lines.push(Line::from(spans));
    }
    Text::from(lines)
}
fn visual_line_count(input: &[char], width: usize) -> usize {
    visual_cursor(input, input.len(), width).0 + 1
}
fn composer_height(app: &App, width: u16) -> u16 {
    let inner = width.saturating_sub(4) as usize;
    let attachments = pending_attachment_rows(app);
    (visual_line_count(&app.input, inner) as u16 + attachments + 2).clamp(3, 19)
}

fn idea_drawer_height(app: &App) -> u16 {
    if app.chat().messages.is_empty()
        && app.input.is_empty()
        && !app.chat().idea_suggestions.is_empty()
    {
        app.chat().idea_suggestions.len() as u16 + 2
    } else {
        0
    }
}

fn landing_composer_rect(area: Rect, height: u16) -> Rect {
    let width = area.width.saturating_sub(4).min(64).max(1).min(area.width);
    let height = height
        .min(area.height.saturating_sub(2))
        .max(1)
        .min(area.height);
    let top = area.y.saturating_add(area.height.saturating_mul(56) / 100);
    let y = top.min(area.bottom().saturating_sub(height.saturating_add(2)));
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        y,
        width,
        height,
    )
}

fn interpolate_rect(from: Rect, to: Rect, progress: f32) -> Rect {
    let lerp = |a: u16, b: u16| crate::animation::lerp(a as f32, b as f32, progress).round() as u16;
    Rect::new(
        lerp(from.x, to.x),
        lerp(from.y, to.y),
        lerp(from.width, to.width),
        lerp(from.height, to.height),
    )
}

fn render_composer_metadata(
    frame: &mut Frame,
    composer: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    if composer.y == 0 || composer.width == 0 {
        return;
    }
    let y = composer.y - 1;
    let reasoning = if app.reasoning_models.contains(&app.chat().model) {
        app.chat().reasoning_mode.label()
    } else {
        "N/A"
    };
    let reasoning_icon = Icons::from_config(&app.theme_config).reasoning();
    let reasoning_text = if reasoning_icon.is_empty() {
        format!("Reasoning {reasoning}")
    } else {
        format!("{reasoning_icon} Reasoning {reasoning}")
    };
    let search_text = if app.chat().web_search_enabled {
        "Search on"
    } else {
        "Search off"
    };
    let search_width = search_text.width() as u16;
    let reasoning_width = reasoning_text.width() as u16;
    let separator = " │ ";
    let separator_width = separator.width() as u16;
    let model_space = composer.width.saturating_sub(
        reasoning_width
            .saturating_add(search_width)
            .saturating_add(separator_width.saturating_mul(2)),
    );
    let model = ellipsize_display(
        &friendly_model_name(&app.chat().model),
        model_space as usize,
    );
    let model_width = model.width() as u16;
    let model_rect = Rect::new(composer.x, y, model_width, 1);
    frame.render_widget(
        Paragraph::new(model).style(
            Style::default()
                .fg(if hovered(app, model_rect) {
                    t.accent
                } else {
                    t.muted
                })
                .bg(if hovered(app, model_rect) {
                    t.surface_high
                } else {
                    t.background
                }),
        ),
        model_rect,
    );
    artifacts.composer_model = Some(model_rect);
    COMPOSER_MODEL_RECT.with(|rect| rect.set(Some(model_rect)));
    let first_separator = Rect::new(model_rect.right(), y, separator_width, 1);
    frame.render_widget(
        Paragraph::new(separator).style(Style::default().fg(t.surface_high)),
        first_separator,
    );
    let reasoning_rect = Rect::new(
        first_separator.right(),
        y,
        reasoning_width.min(composer.right().saturating_sub(first_separator.right())),
        1,
    );
    frame.render_widget(
        Paragraph::new(reasoning_text).style(Style::default().fg(t.muted).bg(
            if hovered(app, reasoning_rect) {
                t.surface_high
            } else {
                t.background
            },
        )),
        reasoning_rect,
    );
    artifacts.composer_reasoning = Some(reasoning_rect);
    if reasoning_rect
        .right()
        .saturating_add(separator_width)
        .saturating_add(search_width)
        <= composer.right()
    {
        let second_separator = Rect::new(reasoning_rect.right(), y, separator_width, 1);
        frame.render_widget(
            Paragraph::new(separator).style(Style::default().fg(t.surface_high)),
            second_separator,
        );
        let search_rect = Rect::new(second_separator.right(), y, search_width, 1);
        frame.render_widget(
            Paragraph::new(search_text).style(
                Style::default()
                    .fg(if app.chat().web_search_enabled {
                        t.accent
                    } else {
                        t.muted
                    })
                    .bg(if hovered(app, search_rect) {
                        t.surface_high
                    } else {
                        t.background
                    }),
            ),
            search_rect,
        );
        artifacts.composer_search = Some(search_rect);
    }
}

fn render_empty_chat(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let title_y = area.y + area.height.saturating_mul(32) / 100;
    frame.render_widget(
        Paragraph::new("New chat")
            .alignment(Alignment::Center)
            .style(Style::default().fg(t.text).add_modifier(Modifier::BOLD)),
        Rect::new(area.x, title_y, area.width, 1),
    );

    let landing_width = area.width.saturating_sub(4).min(64);
    let composer = landing_composer_rect(area, composer_height(app, landing_width));
    artifacts.editor_width = composer.width.saturating_sub(4).max(1) as usize;
    if composer.y > area.y.saturating_add(1) {
        render_composer_metadata(frame, composer, app, t, artifacts);
        if app.input.is_empty() {
            let count = app.chat().idea_suggestions.len().min(3);
            let label_y = composer.bottom().saturating_add(1);
            let cards_y = label_y.saturating_add(1);
            let visible = count.min(area.bottom().saturating_sub(cards_y) as usize);
            if visible > 0 {
                frame.render_widget(
                    Paragraph::new("Ideas:")
                        .style(Style::default().fg(t.muted).add_modifier(Modifier::BOLD)),
                    Rect::new(composer.x, label_y, composer.width, 1),
                );
            }
            for (index, idea) in app.chat().idea_suggestions.iter().take(visible).enumerate() {
                let rect = Rect::new(composer.x, cards_y + index as u16, composer.width, 1);
                let selected =
                    (app.idea_drawer_focused && app.idea_selection == index) || hovered(app, rect);
                frame.render_widget(
                    Paragraph::new(format!(
                        "  {} {}",
                        if selected { "›" } else { " " },
                        ellipsize_display(&idea.title, composer.width.saturating_sub(4) as usize)
                    ))
                    .style(
                        Style::default()
                            .fg(if selected { t.accent } else { t.text })
                            .bg(if selected { t.surface_high } else { t.surface }),
                    ),
                    rect,
                );
                artifacts.idea_regions.push((rect, index));
            }
        }
    }
    render_composer(frame, composer, app, t, artifacts);
}

fn render_idea_drawer(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let color = if app.idea_drawer_focused {
        t.accent
    } else {
        t.surface_high
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .style(Style::default().bg(t.surface))
        .padding(Padding::horizontal(1))
        .title(Line::styled(
            " Ideas ",
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    for (index, suggestion) in app
        .chat()
        .idea_suggestions
        .iter()
        .enumerate()
        .take(inner.height as usize)
    {
        let rect = Rect::new(inner.x, inner.y + index as u16, inner.width, 1);
        let selected =
            (app.idea_drawer_focused && index == app.idea_selection) || hovered(app, rect);
        frame.render_widget(
            Paragraph::new(format!(
                "{} {}",
                if selected { "›" } else { " " },
                suggestion.title
            ))
            .style(Style::default().fg(if selected { t.accent } else { t.muted })),
            rect,
        );
        artifacts.idea_regions.push((rect, index));
    }
}

fn pending_attachment_rows(app: &App) -> u16 {
    app.pending_attachments
        .iter()
        .take(8)
        .map(|attachment| {
            if attachment.kind == crate::app::AttachmentKind::Image {
                2
            } else {
                1
            }
        })
        .sum()
}

fn render_composer(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    artifacts.composer_rect = Some(area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(
            if app.overlay == Overlay::None && !app.idea_drawer_focused {
                if app.is_thinking() { t.user } else { t.accent }
            } else {
                t.surface_high
            },
        ))
        .style(Style::default().bg(t.surface))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let attachment_rows = pending_attachment_rows(app).min(inner.height.saturating_sub(1));
    let mut attachment_y = inner.y;
    for attachment in app.pending_attachments.iter().take(8) {
        if attachment_y >= inner.y + attachment_rows {
            break;
        }
        if attachment.kind == crate::app::AttachmentKind::Image {
            let (width, height) = image_cell_size(
                attachment,
                inner.width.min(10),
                2.min(inner.y + attachment_rows - attachment_y),
                artifacts.cell_size,
            );
            let available_height = height.min(inner.y + attachment_rows - attachment_y);
            let rect = Rect::new(inner.x, attachment_y, width, available_height);
            if rect.width > 0 && rect.height > 0 {
                artifacts.image_placements.push(ImagePlacement {
                    attachment: attachment.clone(),
                    message_id: None,
                    rect,
                    cell_size: artifacts.cell_size,
                    viewport: inner,
                    scroll: 0,
                });
            }
            let text_x = inner.x.saturating_add(width).saturating_add(1);
            frame.render_widget(
                Paragraph::new(attachment_line(
                    attachment,
                    t,
                    Icons::from_config(&app.theme_config),
                    app.theme_config.cost_currency,
                ))
                .wrap(Wrap { trim: true }),
                Rect::new(
                    text_x,
                    attachment_y,
                    inner.right().saturating_sub(text_x),
                    available_height,
                ),
            );
            attachment_y = attachment_y.saturating_add(available_height);
        } else {
            frame.render_widget(
                Paragraph::new(attachment_line(
                    attachment,
                    t,
                    Icons::from_config(&app.theme_config),
                    app.theme_config.cost_currency,
                )),
                Rect::new(inner.x, attachment_y, inner.width, 1),
            );
            attachment_y = attachment_y.saturating_add(1);
        }
    }
    let input_area = Rect::new(
        inner.x,
        inner.y + attachment_rows,
        inner.width,
        inner.height.saturating_sub(attachment_rows),
    );
    let display = if app.input.is_empty() {
        Text::styled("Ask RECA…", Style::default().fg(t.muted))
    } else {
        styled_editor_text(
            &app.input,
            app.selection_range(),
            input_area.width as usize,
            Style::default().fg(t.text),
            Style::default().fg(t.background).bg(t.accent),
        )
    };
    let (cursor_row, cursor_column) =
        visual_cursor(&app.input, app.cursor, input_area.width as usize);
    let viewport = input_area.height as usize;
    let vertical_scroll = cursor_row.saturating_sub(viewport.saturating_sub(1));
    frame.render_widget(
        Paragraph::new(display).scroll((vertical_scroll as u16, 0)),
        input_area,
    );
    if app.overlay == Overlay::None && !app.idea_drawer_focused {
        frame.set_cursor_position((
            input_area.x + cursor_column.min(input_area.width.saturating_sub(1) as usize) as u16,
            input_area.y + (cursor_row - vertical_scroll) as u16,
        ));
    }
}

fn image_cell_size(
    attachment: &crate::app::Attachment,
    max_width: u16,
    max_height: u16,
    cell_size: CellSize,
) -> (u16, u16) {
    if max_width == 0 || max_height == 0 {
        return (0, 0);
    }
    let pixel_width = attachment.width.unwrap_or(1).max(1) as f64;
    let pixel_height = attachment.height.unwrap_or(1).max(1) as f64;
    let scale = (f64::from(max_width) * cell_size.width / pixel_width)
        .min(f64::from(max_height) * cell_size.height / pixel_height);
    let width = (pixel_width * scale / cell_size.width).ceil() as u16;
    let height = (pixel_height * scale / cell_size.height).ceil() as u16;
    (width.clamp(1, max_width), height.clamp(1, max_height))
}

fn attachment_line<'a>(
    attachment: &'a crate::app::Attachment,
    t: &Theme,
    icons: Icons,
    currency: crate::theme::CostCurrency,
) -> Line<'a> {
    let details = match (attachment.width, attachment.height) {
        (Some(width), Some(height)) => format!("{}×{} · {}", width, height, attachment.mime_type),
        _ => format!("{} bytes · {}", attachment.size, attachment.mime_type),
    };
    let mut spans = vec![
        Span::styled(
            format!(
                "  {}",
                icons.decorate(
                    match attachment.kind {
                        crate::app::AttachmentKind::Image => icons.image(),
                        crate::app::AttachmentKind::Audio => icons.audio(),
                        crate::app::AttachmentKind::Text => icons.file(),
                    },
                    ""
                )
            ),
            Style::default().fg(t.accent),
        ),
        Span::styled(
            attachment.name.as_str(),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" · {details}"), Style::default().fg(t.muted)),
    ];
    if let Some(generation) = &attachment.generation {
        spans.push(Span::styled(
            format!(" · generated · {}", generation.model),
            Style::default().fg(t.muted),
        ));
        if let Some(cost) = generation.cost_usd {
            spans.push(Span::styled(
                format!(" · {}", money(cost, currency)),
                Style::default().fg(t.accent),
            ));
        }
    }
    Line::from(spans)
}

fn audio_attachment_lines<'a>(
    attachment: &'a crate::app::Attachment,
    app: &App,
    t: &Theme,
    width: u16,
) -> Vec<Line<'a>> {
    let icons = Icons::from_config(&app.theme_config);
    let (playing, position) = app.audio_state(attachment.id);
    let duration = attachment.duration_seconds;
    let configured_icon = if playing { icons.pause() } else { icons.run() };
    let action_icon = if configured_icon.is_empty() {
        if playing { "Ⅱ" } else { "▶" }
    } else {
        configured_icon
    };
    let timing = match duration {
        Some(duration) => format!(
            "{}/{}",
            format_audio_time(position),
            format_audio_time(duration)
        ),
        None => format_audio_time(position),
    };
    let available = width.saturating_sub(8).max(8) as usize;
    let progress_width = available.min(32);
    let (filled, completed) = audio_progress(position, duration, progress_width);
    let remaining = progress_width.saturating_sub(filled);
    let mut progress = vec![
        Span::styled(format!("  {action_icon} "), Style::default().fg(t.accent)),
        Span::styled("", Style::default().fg(t.accent)),
        Span::styled("█".repeat(filled), Style::default().fg(t.accent)),
    ];
    if completed {
        progress.push(Span::styled("", Style::default().fg(t.accent)));
    } else {
        progress.extend([
            Span::styled("", Style::default().fg(t.accent).bg(t.surface_high)),
            Span::styled(" ".repeat(remaining), Style::default().bg(t.surface_high)),
            Span::styled("", Style::default().fg(t.surface_high)),
        ]);
    }
    vec![
        Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(
                attachment.name.as_str(),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" • {timing}"), Style::default().fg(t.muted)),
        ]),
        Line::from(progress),
    ]
}

fn audio_progress(position: f64, duration: Option<f64>, width: usize) -> (usize, bool) {
    let Some(duration) = duration.filter(|duration| *duration > 0.0) else {
        return (0, false);
    };
    let ratio = (position / duration).clamp(0.0, 1.0);
    if ratio >= 1.0 {
        (width, true)
    } else {
        (
            ((ratio * width as f64).floor() as usize).min(width.saturating_sub(1)),
            false,
        )
    }
}

fn format_audio_time(seconds: f64) -> String {
    let seconds = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn usage_cost_label(usage: crate::app::Usage, currency: crate::theme::CostCurrency) -> String {
    match usage.codex {
        Some(quota) if usage.cost > 0.0 => {
            format!("{} + {}", money(usage.cost, currency), quota.label())
        }
        Some(quota) => quota.label(),
        None => money(usage.cost, currency),
    }
}

fn conversation_cost_label(app: &App) -> String {
    usage_cost_label(app.conversation_usage(), app.theme_config.cost_currency)
}

fn display_path(path: &std::path::Path) -> String {
    if let Ok(home) = std::env::var("HOME") {
        if path.starts_with(&home) {
            if let Ok(rel) = path.strip_prefix(&home) {
                return format!("~/{}", rel.display());
            }
        }
    }
    path.display().to_string()
}

fn dollars(value: f64) -> String {
    if value >= 1.0 {
        format!("${value:.4}")
    } else {
        format!("${value:.6}")
    }
}
fn money(value: f64, currency: crate::theme::CostCurrency) -> String {
    let value = currency.convert(value);
    match currency {
        crate::theme::CostCurrency::Usd => dollars(value),
        crate::theme::CostCurrency::Eur => format!("€{value:.6}"),
        crate::theme::CostCurrency::Gbp => format!("£{value:.6}"),
        crate::theme::CostCurrency::Huf => format!("{value:.2} Ft"),
    }
}
fn popup(frame: &Frame, width: u16, height: u16) -> Rect {
    if let Some(area) = SETTINGS_CONTENT_RECT.with(std::cell::Cell::get) {
        LAST_POPUP_RECT.with(|rect| rect.set(Some(area)));
        return area;
    }
    let scale = MODAL_SCALE.with(std::cell::Cell::get).clamp(0.9, 1.0);
    let final_width = width.min(frame.area().width.saturating_sub(2));
    let final_height = height.min(frame.area().height.saturating_sub(2));
    let width = (final_width as f32 * scale).round() as u16;
    let height = (final_height as f32 * scale).round() as u16;
    let vertical = Layout::vertical([Constraint::Length(
        if PICKER_ANCHOR.with(std::cell::Cell::get) {
            final_height
        } else {
            height
        },
    )])
    .flex(Flex::Center)
    .split(frame.area());
    let mut area = Layout::horizontal([Constraint::Length(
        if PICKER_ANCHOR.with(std::cell::Cell::get) {
            final_width
        } else {
            width
        },
    )])
    .flex(Flex::Center)
    .split(vertical[0])[0];
    if PICKER_ANCHOR.with(std::cell::Cell::get) {
        area.x = area.right().saturating_sub(width);
        area.y = area
            .y
            .saturating_add(final_height.saturating_sub(height) / 3);
        area.width = width;
        area.height = height;
    }
    let offset = POPUP_OFFSET_X.with(std::cell::Cell::get);
    area.x = if offset.is_negative() {
        area.x.saturating_sub(offset.unsigned_abs())
    } else {
        area.x.saturating_add(offset as u16)
    };
    area.x = area.x.min(frame.area().right().saturating_sub(area.width));
    LAST_POPUP_RECT.with(|rect| rect.set(Some(area)));
    area
}

fn popup_above(frame: &Frame, width: u16, height: u16, anchor: Option<Rect>) -> Rect {
    let mut area = popup(frame, width, height);
    let Some(anchor) = anchor.filter(|anchor| anchor.width > 0) else {
        return area;
    };
    let screen = frame.area();
    area.width = area.width.min(anchor.width);
    let available_height = anchor.y.saturating_sub(screen.y).saturating_sub(1);
    if available_height > 0 {
        area.height = area.height.min(available_height);
        area.y = anchor.y.saturating_sub(area.height + 1);
    }
    let offset = POPUP_OFFSET_X.with(std::cell::Cell::get);
    let centered_x = anchor
        .x
        .saturating_add(anchor.width / 2)
        .saturating_sub(area.width / 2);
    area.x = if offset.is_negative() {
        centered_x.saturating_sub(offset.unsigned_abs())
    } else {
        centered_x.saturating_add(offset as u16)
    };
    area.x = area.x.clamp(
        screen.x,
        screen.right().saturating_sub(area.width).max(screen.x),
    );
    LAST_POPUP_RECT.with(|rect| rect.set(Some(area)));
    area
}

fn popup_block<'a>(title: &'a str, t: &Theme) -> Block<'a> {
    if SETTINGS_CONTENT_RECT.with(std::cell::Cell::get).is_some() {
        return Block::default().style(Style::default().bg(t.background));
    }
    let emphasis = MODAL_SCALE.with(std::cell::Cell::get);
    let pulse = SUCCESS_PULSE.with(std::cell::Cell::get);
    Block::default()
        .title(format!(" {title} "))
        .title_style(if emphasis < 0.97 {
            Style::default().fg(t.muted)
        } else {
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
        })
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if pulse > 0.15 {
            t.accent
        } else {
            t.surface_high
        }))
        .style(Style::default().bg(t.surface))
        .padding(Padding::new(2, 2, 1, 1))
}

fn render_chats(frame: &mut Frame, app: &App, t: &Theme) {
    let icons = Icons::from_config(&app.theme_config);
    let area = popup(frame, 54, (app.chats.len() as u16 + 6).min(18));
    frame.render_widget(Clear, area);
    let block = popup_block("Conversations", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let indices = app.filtered_chat_indices();
    let items = indices
        .iter()
        .map(|&i| {
            let chat = &app.chats[i];
            let model = ellipsize(short_model_name(&chat.model), 14);
            let marker = conversation_marker(app, i, icons);
            let mode = if app.theme_config.show_conversation_modes {
                if chat.work_mode { " WORK " } else { " CHAT " }
            } else {
                ""
            };
            let fixed = marker.width() + mode.width() + 5 + model.chars().count();
            let title = ellipsize(
                &chat.title,
                inner.width.saturating_sub(fixed as u16).max(4) as usize,
            );
            let mode_style = if chat.work_mode {
                Style::default()
                    .fg(t.background)
                    .bg(t.user)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD)
            };
            ListItem::new(Line::from(vec![
                Span::raw(marker),
                Span::styled(mode, mode_style),
                Span::raw(" "),
                Span::styled(title, Style::default().fg(t.text)),
                Span::styled(format!("  ·  {model}"), Style::default().fg(t.muted)),
            ]))
        })
        .collect::<Vec<_>>();
    let mut state = ListState::default().with_selected(Some(animated_selection(app)));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        Rect::new(
            inner.x,
            inner.y + 2,
            inner.width,
            inner.height.saturating_sub(2),
        ),
        &mut state,
    );
    frame.render_widget(
        Paragraph::new(format!(
            "Search [{}]: {}",
            match app.conversation_filter {
                crate::app::ConversationFilter::All => "ALL",
                crate::app::ConversationFilter::Chat => "CHAT",
                crate::app::ConversationFilter::Work => "WORK",
            },
            app.conversation_query.iter().collect::<String>()
        ))
        .style(Style::default().fg(t.accent)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
}

fn render_rename(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 52, 8);
    frame.render_widget(Clear, area);
    let block = popup_block("Rename conversation", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let text = app.rename_input.iter().collect::<String>();
    frame.render_widget(
        Paragraph::new(text.as_str()).style(Style::default().fg(t.text).bg(t.surface_high)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let cursor = app
        .rename_input
        .iter()
        .map(|c| c.width().unwrap_or(0))
        .sum::<usize>();
    frame.set_cursor_position((
        inner.x + cursor.min(inner.width.saturating_sub(1) as usize) as u16,
        inner.y,
    ));
}
fn render_help(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 62, 30);
    frame.render_widget(Clear, area);
    let mut lines = crate::keybind::Action::ALL
        .into_iter()
        .map(|action| format!("{:<31} {}", action.name(), app.keybinds.label(action)))
        .collect::<Vec<_>>();
    lines.push("F12 always opens Keybinds for recovery.".into());
    frame.render_widget(
        Paragraph::new(lines.join("\n"))
            .block(popup_block("Keyboard shortcuts", t))
            .style(Style::default().fg(t.text)),
        area,
    );
}

fn pad_display(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

fn settings_nav_index(overlay: Overlay, selection: usize) -> usize {
    match overlay {
        Overlay::Settings => selection.min(5),
        Overlay::ApiKey => 0,
        Overlay::ModelSettings => 1,
        Overlay::Appearance => 2,
        Overlay::Preferences | Overlay::SearchSettings | Overlay::Recall | Overlay::Keybinds => 3,
        Overlay::Presets => 4,
        Overlay::Memories => 5,
        _ => 0,
    }
}

fn settings_page_title(overlay: Overlay, selection: usize) -> &'static str {
    match overlay {
        Overlay::Settings => [
            "Provider",
            "Models",
            "Appearance",
            "Preferences",
            "Presets",
            "Memory",
        ][selection.min(5)],
        Overlay::ApiKey => "Provider",
        Overlay::ModelSettings => "Models",
        Overlay::Appearance => "Appearance",
        Overlay::Preferences => "Preferences",
        Overlay::SearchSettings => "Search",
        Overlay::Recall => "Recall",
        Overlay::Keybinds => "Keybinds",
        Overlay::Presets => "Presets",
        Overlay::Memories => "Memory",
        _ => "Settings",
    }
}

fn render_settings_shell(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    overlay: Overlay,
    artifacts: &mut RenderArtifacts,
) -> Option<Rect> {
    let screen = frame.area();
    if screen.width < 72 || screen.height < 25 {
        return None;
    }
    let width = (if overlay == Overlay::Memories {
        110
    } else {
        90
    })
    .min(screen.width.saturating_sub(2));
    let height = 31.min(screen.height.saturating_sub(2));
    let mut area = Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    );
    let previous = app.animations.previous_settings_page;
    let transitioning = !app
        .animations
        .settings_page
        .finished(std::time::Instant::now());
    if transitioning && (previous == Some(Overlay::Settings) || app.overlay == Overlay::Settings) {
        let progress = app
            .animations
            .settings_page
            .value(std::time::Instant::now());
        let progress = if app.overlay == Overlay::Settings {
            1.0 - progress
        } else {
            progress
        };
        let compact_width = 32.min(width);
        let compact_height = 23.min(height);
        area.width = compact_width + ((width - compact_width) as f32 * progress).round() as u16;
        area.height = compact_height + ((height - compact_height) as f32 * progress).round() as u16;
        area.x = screen.x + (screen.width - area.width) / 2;
        area.y = screen.y + (screen.height - area.height) / 2;
    }
    frame.render_widget(Clear, area);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(t.surface_high))
            .style(Style::default().bg(t.background)),
        area,
    );
    let nav_width = 32.min(area.width);
    let right = app.theme_config.conversation_layout == ConversationLayout::Right;
    let nav = if right {
        Rect::new(area.right() - nav_width, area.y, nav_width, area.height)
    } else {
        Rect::new(area.x, area.y, nav_width, area.height)
    };
    let detail = if right {
        Rect::new(area.x, area.y, area.width - nav_width, area.height)
    } else {
        Rect::new(nav.right(), area.y, area.width - nav_width, area.height)
    };
    let seam = if right { nav.x } else { nav.right() - 1 };
    let active = settings_nav_index(overlay, app.overlay_selection);
    if detail.width > 0 {
        let button_height = if nav.height < 23 { 2 } else { 3 };
        let selected_top = nav.y + 3 + active as u16 * button_height;
        let selected_bottom = selected_top + button_height - 1;
        for y in area.y + 1..area.bottom().saturating_sub(1) {
            let distance = if y < selected_top {
                selected_top - y
            } else {
                y.saturating_sub(selected_bottom)
            };
            let accent = (1.0 - distance as f32 / 6.0).clamp(0.0, 1.0);
            frame.render_widget(
                Paragraph::new("│").style(Style::default().fg(blend_color(
                    t.surface_high,
                    t.accent,
                    accent,
                ))),
                Rect::new(seam, y, 1, 1),
            );
        }
    }
    render_settings_nav(
        frame,
        app,
        t,
        nav,
        (detail.width > 0).then_some(seam),
        active,
        artifacts,
    );
    if detail.width > 6 {
        let title = crate::i18n::tr(
            app.language,
            settings_page_title(overlay, app.overlay_selection),
        );
        frame.render_widget(
            Paragraph::new(title).style(Style::default().fg(t.text).add_modifier(Modifier::BOLD)),
            Rect::new(
                detail.x + 3,
                detail.y + 1,
                detail.width.saturating_sub(5),
                1,
            ),
        );
    }
    Some(Rect::new(
        detail.x + 3,
        detail.y + 3,
        detail.width.saturating_sub(5),
        detail.height.saturating_sub(5),
    ))
}

fn render_settings_nav(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    nav: Rect,
    seam: Option<u16>,
    active: usize,
    artifacts: &mut RenderArtifacts,
) {
    let right = app.theme_config.conversation_layout == ConversationLayout::Right;
    frame.render_widget(
        Paragraph::new(crate::i18n::tr(app.language, "Settings"))
            .style(Style::default().fg(t.text).add_modifier(Modifier::BOLD)),
        Rect::new(nav.x + 3, nav.y + 1, nav.width.saturating_sub(5), 1),
    );
    for (index, name) in [
        "Provider",
        "Models",
        "Appearance",
        "Preferences",
        "Presets",
        "Memory",
    ]
    .into_iter()
    .enumerate()
    {
        let button_height = if nav.height < 23 { 2 } else { 3 };
        let y = nav.y + 3 + index as u16 * button_height;
        if y + button_height > nav.bottom().saturating_sub(2) {
            break;
        }
        let rect = if seam.is_some() && right {
            Rect::new(nav.x + 3, y, nav.width.saturating_sub(5), button_height)
        } else if seam.is_some() {
            Rect::new(nav.x + 2, y, nav.width.saturating_sub(5), button_height)
        } else {
            Rect::new(nav.x + 2, y, nav.width.saturating_sub(4), button_height)
        };
        let selected = active == index;
        let pointed = hovered(app, rect);
        let borders = if selected && seam.is_some() {
            if right {
                Borders::TOP | Borders::BOTTOM | Borders::RIGHT
            } else {
                Borders::TOP | Borders::BOTTOM | Borders::LEFT
            }
        } else {
            Borders::ALL
        };
        frame.render_widget(
            Block::default()
                .borders(borders)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(if selected || pointed {
                    t.accent
                } else {
                    t.surface_high
                }))
                .style(Style::default().bg(if selected || pointed {
                    t.surface
                } else {
                    t.background
                })),
            rect,
        );
        if selected && let Some(seam) = seam {
            let (start, end) = if right {
                (seam + 1, rect.x)
            } else {
                (rect.right(), seam)
            };
            for x in start..end {
                for (y, symbol) in [(rect.y, "─"), (rect.bottom() - 1, "─")] {
                    frame.render_widget(
                        Paragraph::new(symbol).style(Style::default().fg(t.accent)),
                        Rect::new(x, y, 1, 1),
                    );
                }
            }
            for row in rect.y..rect.bottom() {
                let symbol = if row == rect.y {
                    if right { "╰" } else { "╯" }
                } else if row == rect.bottom() - 1 {
                    if right { "╭" } else { "╮" }
                } else {
                    " "
                };
                frame.render_widget(
                    Paragraph::new(symbol).style(Style::default().fg(t.accent).bg(
                        if symbol != " " {
                            t.background
                        } else {
                            t.surface
                        },
                    )),
                    Rect::new(seam, row, 1, 1),
                );
            }
        }
        frame.render_widget(
            Paragraph::new(crate::i18n::tr(app.language, name))
                .style(Style::default().fg(if selected || pointed { t.text } else { t.muted })),
            Rect::new(
                rect.x + 2,
                rect.y + button_height - 2,
                rect.width.saturating_sub(3),
                1,
            ),
        );
        artifacts.settings_nav_regions.push((rect, index));
    }
    let version = env!("CARGO_PKG_VERSION");
    frame.render_widget(
        Paragraph::new(version).style(Style::default().fg(t.muted)),
        Rect::new(
            nav.x + 3,
            nav.bottom().saturating_sub(2),
            nav.width.saturating_sub(5),
            1,
        ),
    );
}

fn render_settings(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let area = popup(frame, 32, 23);
    frame.render_widget(Clear, area);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(t.surface_high))
            .style(Style::default().bg(t.background)),
        area,
    );
    render_settings_nav(
        frame,
        app,
        t,
        area,
        None,
        app.overlay_selection.min(5),
        artifacts,
    );
}

fn render_preferences(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let tr = |text| crate::i18n::tr(app.language, text);
    let area = popup(frame, 58, 15);
    frame.render_widget(Clear, area);
    let inner = popup_block(tr("Preferences"), t).inner(area);
    let rows = [
        (
            tr("New chat on startup"),
            tr(if app.new_chat_on_startup { "On" } else { "Off" }),
        ),
        (
            tr("New chat suggestions"),
            tr(if app.new_chat_suggestions {
                "On"
            } else {
                "Off"
            }),
        ),
        (tr("Language"), app.language.label()),
        (tr("Search"), app.search_config.backend.label()),
        (tr("Recall"), app.recall_config.indexing_mode.label()),
        (tr("Keybinds"), "Customize shortcuts"),
    ];
    let items = rows
        .into_iter()
        .enumerate()
        .map(|(index, (label, value))| {
            ListItem::new(Line::from(vec![
                Span::styled(pad_display(label, 24), Style::default().fg(t.text)),
                Span::styled(value, Style::default().fg(t.muted)),
            ]))
            .style(Style::default().bg(
                if hovered(
                    app,
                    Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                ) {
                    t.surface_high
                } else {
                    t.surface
                },
            ))
        })
        .collect::<Vec<_>>();
    artifacts.overlay_rows.extend((0..rows.len()).map(|index| {
        (
            Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
            index,
        )
    }));
    let mut state = ListState::default().with_selected(Some(animated_selection(app)));
    frame.render_stateful_widget(
        List::new(items)
            .block(popup_block(tr("Preferences"), t))
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}

fn render_keybinds(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let area = popup(frame, 68, 32);
    frame.render_widget(Clear, area);
    let inner = popup_block(crate::i18n::tr(app.language, "Keybinds"), t).inner(area);
    let items = crate::keybind::Action::ALL
        .into_iter()
        .enumerate()
        .map(|(index, action)| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{:<34}", action.name()),
                    Style::default().fg(t.text),
                ),
                Span::styled(
                    app.keybind_draft.label(action),
                    Style::default().fg(t.accent),
                ),
            ]))
            .style(Style::default().bg(
                if hovered(
                    app,
                    Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                ) {
                    t.surface_high
                } else {
                    t.surface
                },
            ))
        })
        .collect::<Vec<_>>();
    artifacts
        .overlay_rows
        .extend((0..crate::keybind::Action::ALL.len()).map(|index| {
            (
                Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                index,
            )
        }));
    let mut state = ListState::default().with_selected(Some(app.overlay_selection));
    frame.render_stateful_widget(
        List::new(items)
            .block(popup_block(
                if app.keybind_capture {
                    "Press a new binding · Esc cancels capture"
                } else {
                    crate::i18n::tr(app.language, "Keybinds")
                },
                t,
            ))
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}

fn render_keybind_conflict(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 64, 11);
    frame.render_widget(Clear, area);
    let text = app.keybind_conflict.as_ref().map_or_else(
        || "No binding conflict".to_owned(),
        |conflict| format!(
            "{} is already assigned to {}.\n\nReplace it? The two actions will swap bindings.\n\nEnter/Y replace · Esc/N cancel",
            conflict.binding.label(), conflict.existing.name()
        ),
    );
    frame.render_widget(
        Paragraph::new(text)
            .block(popup_block("Binding conflict", t))
            .style(Style::default().fg(t.text)),
        area,
    );
}

fn render_recall(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let area = popup(frame, 72, 35);
    frame.render_widget(Clear, area);
    let block = popup_block(crate::i18n::tr(app.language, "Recall"), t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    artifacts.overlay_rows.extend((0..11).map(|index| {
        (
            Rect::new(inner.x, inner.y + index as u16 * 2, inner.width, 1),
            index,
        )
    }));
    let label = |index, name| {
        let marker = field_marker(app, app.recall_field == index, app.recall_editing);
        Line::from(vec![Span::styled(
            format!("{marker}{name:<27}"),
            Style::default()
                .fg(if app.recall_field == index {
                    t.accent
                } else {
                    t.text
                })
                .add_modifier(if app.recall_field == index {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                })
                .bg(
                    if hovered(
                        app,
                        Rect::new(inner.x, inner.y + index as u16 * 2, inner.width, 1),
                    ) {
                        t.surface_high
                    } else {
                        t.surface
                    },
                ),
        )])
    };
    let rows = vec![
        label(0, "Summarizer model"),
        Line::styled(
            format!("    {}", app.recall_draft.summarizer_model),
            Style::default().fg(t.muted),
        ),
        label(1, "Chunk target tokens"),
        Line::styled(
            format!("    {}", app.recall_draft.chunk_target_tokens),
            Style::default().fg(t.muted),
        ),
        label(2, "Indexing mode"),
        Line::styled(
            format!("    {}", app.recall_draft.indexing_mode.label()),
            Style::default().fg(t.muted),
        ),
        label(3, "Maximum recall results"),
        Line::styled(
            format!("    {}", app.recall_draft.max_results),
            Style::default().fg(t.muted),
        ),
        label(4, "Context compaction"),
        Line::styled(
            format!(
                "    {}",
                if app.recall_draft.context_compaction {
                    "On"
                } else {
                    "Off"
                }
            ),
            Style::default().fg(t.muted),
        ),
        label(5, "Compaction starts at"),
        Line::styled(
            format!("    {}%", app.recall_draft.compaction_start_percent),
            Style::default().fg(t.muted),
        ),
        label(6, "Compaction target"),
        Line::styled(
            format!("    {}%", app.recall_draft.compaction_target_percent),
            Style::default().fg(t.muted),
        ),
        label(7, "Response reserve"),
        Line::styled(
            format!("    {}%", app.recall_draft.response_reserve_percent),
            Style::default().fg(t.muted),
        ),
        label(8, "Fallback context size"),
        Line::styled(
            format!("    {} tokens", app.recall_draft.fallback_context_tokens),
            Style::default().fg(t.muted),
        ),
        label(9, "Recent message window"),
        Line::styled(
            format!("    {} messages", app.recall_draft.recent_message_window),
            Style::default().fg(t.muted),
        ),
        label(10, "Web cache TTL"),
        Line::styled(
            format!("    {} seconds", app.recall_draft.web_cache_ttl_secs),
            Style::default().fg(t.muted),
        ),
        Line::from(""),
        Line::styled(
            if app.recall_status.is_empty() {
                "Summaries are cached separately; conversations remain authoritative."
            } else {
                app.recall_status.as_str()
            },
            Style::default().fg(t.user),
        ),
    ];
    frame.render_widget(
        Paragraph::new(rows).wrap(Wrap { trim: false }),
        Rect::new(
            inner.x,
            inner.y,
            inner.width,
            inner.height.saturating_sub(2),
        ),
    );
}

fn render_api_key(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 76, 20);
    frame.render_widget(Clear, area);
    let block = popup_block("Providers · OpenRouter / Codex", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let masked = "•".repeat(app.secret_input.len());
    frame.render_widget(
        Paragraph::new(if masked.is_empty() {
            "Paste API key…"
        } else {
            masked.as_str()
        })
        .style(
            Style::default()
                .fg(if app.secret_input.is_empty() {
                    t.muted
                } else {
                    t.text
                })
                .bg(t.surface_high),
        ),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    frame.render_widget(
        Paragraph::new("Stored locally with user-only file permissions.")
            .style(Style::default().fg(t.muted)),
        Rect::new(inner.x, inner.y + 2, inner.width, 1),
    );
    let account = if app.credits_pending
        || (app.openrouter_credits_usd.is_none() && app.openrouter_credits_error.is_none())
    {
        "Loading…".to_owned()
    } else if let Some(remaining) = app.openrouter_credits_usd {
        format!(
            "{} remaining",
            money(remaining, app.theme_config.cost_currency)
        )
    } else {
        app.openrouter_credits_error
            .clone()
            .unwrap_or_else(|| "Unavailable".into())
    };
    let masked_key = app
        .provider_hint
        .split_once(" · ")
        .map_or(app.provider_hint.as_str(), |(masked, _)| masked);
    let openrouter_status = if app.provider_hint == "Not configured" {
        format!(
            "OpenRouter: {}",
            crate::i18n::tr(app.language, "Not configured")
        )
    } else {
        format!("OpenRouter: {masked_key} · {account}")
    };
    frame.render_widget(
        Paragraph::new(ellipsize_display(&openrouter_status, inner.width as usize))
            .style(Style::default().fg(t.muted)),
        Rect::new(inner.x, inner.y + 3, inner.width, 1),
    );
    frame.set_cursor_position((
        inner.x
            + app
                .secret_input
                .len()
                .min(inner.width.saturating_sub(1) as usize) as u16,
        inner.y,
    ));
    frame.render_widget(
        Paragraph::new(format!("OpenRouter: Enter save · Ctrl+D remove\n\nCodex: Ctrl+L sign in · Ctrl+O sign out (also CLI)\nCtrl+K cancels login\n{}\nCodex · {}\n{}\nUses Codex CLI credentials; Esc closes this panel.", app.codex_status, app.codex_limits.label(), app.codex_limits.resets()))
            .wrap(Wrap { trim:false }).style(Style::default().fg(t.text)),
        Rect::new(inner.x,inner.y+4,inner.width,inner.height.saturating_sub(4)),
    );
}

fn short_model_name(model: &str) -> &str {
    model
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(model)
}

fn friendly_model_name(model: &str) -> String {
    short_model_name(model).replace('-', " ")
}

fn render_models(frame: &mut Frame, app: &App, t: &Theme) {
    let area = if app.model_picker_target == crate::app::ModelPickerTarget::QuickChat {
        quick_model_picker_area(frame, app)
    } else {
        popup(frame, 78, 22)
    };
    frame.render_widget(Clear, area);
    let block = popup_block("Choose model", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let query = app.model_query.iter().collect::<String>();
    let needle = query.to_lowercase();
    let filtered = app
        .models
        .iter()
        .filter(|model| {
            if app.model_picker_target == crate::app::ModelPickerTarget::Image {
                app.image_models.contains_key(*model)
            } else {
                matches!(
                    app.model_picker_target,
                    crate::app::ModelPickerTarget::Summarizer
                        | crate::app::ModelPickerTarget::Naming
                        | crate::app::ModelPickerTarget::Idea
                        | crate::app::ModelPickerTarget::MemoryModel
                ) || app.tool_models.contains(*model)
            }
        })
        .filter(|model| model.to_lowercase().contains(&needle))
        .collect::<Vec<_>>();
    let items = if app.models.is_empty() {
        vec![ListItem::new("Loading models…")]
    } else {
        filtered
            .iter()
            .enumerate()
            .map(|(row, model)| {
                let price = app.model_prices_per_million.get(*model).copied();
                let mut spans = vec![Span::styled(
                    friendly_model_name(model),
                    Style::default().fg(t.text),
                )];
                if let Some(price) = price {
                    spans.push(Span::styled(
                        format!("  ${price:.2}/M avg"),
                        Style::default().fg(t.accent),
                    ));
                }
                ListItem::new(Line::from(spans)).style(Style::default().bg(
                    if hovered(
                        app,
                        Rect::new(inner.x, inner.y + 2 + row as u16, inner.width, 1),
                    ) {
                        t.surface_high
                    } else {
                        t.surface
                    },
                ))
            })
            .collect()
    };
    let mut state =
        ListState::default().with_selected((!filtered.is_empty()).then_some(app.overlay_selection));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        Rect::new(
            inner.x,
            inner.y + 2,
            inner.width,
            inner.height.saturating_sub(2),
        ),
        &mut state,
    );
    let search = Rect::new(inner.x, inner.y, inner.width, 1);
    frame.render_widget(
        Paragraph::new(format!("Search: {query}"))
            .style(Style::default().fg(t.accent).bg(t.surface_high)),
        search,
    );
}

fn quick_model_picker_area(frame: &Frame, app: &App) -> Rect {
    let main = ACTIVE_MAIN_RECT
        .with(std::cell::Cell::get)
        .unwrap_or(frame.area());
    let anchor = COMPOSER_MODEL_RECT.with(std::cell::Cell::get);
    let width = 72.min(main.width.saturating_sub(2)).max(1);
    let height = 20.min(main.height.saturating_sub(4)).max(3);
    let progress = if app.theme_config.animations == crate::theme::AnimationLevel::Full {
        app.animations
            .model_picker
            .value(std::time::Instant::now())
            .clamp(0.0, 1.0)
    } else {
        1.0
    };
    let animated_height = if app.theme_config.animations == crate::theme::AnimationLevel::Full {
        ((height as f32 * progress).round() as u16).clamp(3, height)
    } else {
        height
    };
    let x = anchor
        .map_or(main.x, |rect| rect.x)
        .min(main.right().saturating_sub(width));
    let bottom = anchor.map_or(main.bottom(), |rect| rect.y);
    Rect::new(
        x,
        bottom.saturating_sub(animated_height).max(main.y),
        width,
        animated_height,
    )
}

fn render_model_settings(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let area = popup(frame, 72, 18);
    frame.render_widget(Clear, area);
    let inner = popup_block(crate::i18n::tr(app.language, "Models"), t).inner(area);
    let rows = [
        ("Primary model", app.chat().model.as_str(), true),
        ("Reasoning", app.default_reasoning_mode.label(), false),
        (
            "Multimedia fallback",
            if app.multimedia_fallback_model.is_empty() {
                "Not configured"
            } else {
                app.multimedia_fallback_model.as_str()
            },
            true,
        ),
        (
            "Image model",
            if app.image_model.is_empty() {
                "Not configured"
            } else {
                app.image_model.as_str()
            },
            true,
        ),
        (
            "Summarizer model",
            if app.recall_config.summarizer_model.is_empty() {
                "Not configured"
            } else {
                app.recall_config.summarizer_model.as_str()
            },
            true,
        ),
        (
            "Naming model",
            if app.naming_model.is_empty() {
                "Not configured"
            } else {
                app.naming_model.as_str()
            },
            true,
        ),
        (
            "Idea model",
            if app.idea_model.is_empty() {
                "Not configured"
            } else {
                app.idea_model.as_str()
            },
            true,
        ),
        (
            "Memory model",
            if app.memory_model.is_empty() {
                "Disabled"
            } else {
                app.memory_model.as_str()
            },
            true,
        ),
    ];
    let items = rows
        .into_iter()
        .enumerate()
        .map(|(index, (label, value, is_model))| {
            let vision = if is_model && app.vision_models.contains(value) {
                " · vision"
            } else if is_model && app.image_models.contains_key(value) {
                " · image generation"
            } else {
                ""
            };
            let provider = if is_model {
                Icons::from_config(&app.theme_config).provider(value)
            } else {
                ""
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{label:<23}"), Style::default().fg(t.text)),
                Span::styled(
                    if provider.is_empty() {
                        String::new()
                    } else {
                        format!("{provider} ")
                    },
                    Style::default().fg(t.accent),
                ),
                Span::styled(format!("{value}{vision}"), Style::default().fg(t.muted)),
            ]))
            .style(Style::default().bg(
                if hovered(
                    app,
                    Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                ) {
                    t.surface_high
                } else {
                    t.surface
                },
            ))
        })
        .collect::<Vec<_>>();
    artifacts.overlay_rows.extend((0..rows.len()).map(|index| {
        (
            Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
            index,
        )
    }));
    let mut state = ListState::default().with_selected(Some(animated_selection(app)));
    frame.render_stateful_widget(
        List::new(items)
            .block(popup_block(crate::i18n::tr(app.language, "Models"), t))
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}

fn render_search_settings(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let area = popup(frame, 72, 19);
    frame.render_widget(Clear, area);
    let block = popup_block("Web research", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let c = &app.search_draft;
    let key = if app.search_editing && app.search_field == 1 {
        "•".repeat(app.secret_input.len().min(30))
    } else {
        crate::secrets::search_key_hint(c.backend)
    };
    let values = [
        c.backend.label().to_owned(),
        key,
        c.effective_mode().into(),
        if c.allow_paid {
            "Allowed · consumes credits"
        } else {
            "Blocked"
        }
        .into(),
        c.max_results.to_string(),
        if app.search_editing && app.search_field == 5 {
            app.search_input.clone()
        } else {
            if c.searxng_url.is_empty() {
                "Not configured".into()
            } else {
                c.searxng_url.clone()
            }
        },
        if c.allow_private_searxng {
            "Allowed for configured instance only"
        } else {
            "Blocked"
        }
        .into(),
        c.max_queries.to_string(),
        c.max_pages.to_string(),
        format!("~{}", c.max_response_tokens),
        format!("~{}", c.max_total_tokens),
        format!("\u{24}{:.2} per turn", c.max_spend_usd),
        format!("{}s", c.timeout_secs),
        format!("{} minutes", c.page_cache_ttl_secs / 60),
    ];
    let labels = [
        "Provider",
        "API key",
        "Search mode",
        "Paid searches",
        "Results per query",
        "SearXNG URL",
        "Private SearXNG",
        "Query limit",
        "Page limit",
        "Excerpt token limit",
        "Total web token limit",
        "Spending limit",
        "Request timeout",
        "Page cache TTL",
    ];
    let visible = inner.height.saturating_sub(2) as usize;
    let start = app.search_field.saturating_sub(visible.saturating_sub(1));
    let items = labels
        .iter()
        .zip(values)
        .enumerate()
        .skip(start)
        .take(visible)
        .map(|(index, (label, value))| {
            let rect = Rect::new(inner.x, inner.y + (index - start) as u16, inner.width, 1);
            artifacts.overlay_rows.push((rect, index));
            ListItem::new(Line::from(vec![
                Span::styled(format!("{label:<23}"), Style::default().fg(t.text)),
                Span::styled(
                    value,
                    Style::default().fg(if index == 3 && c.allow_paid {
                        t.user
                    } else {
                        t.muted
                    }),
                ),
            ]))
            .style(Style::default().bg(if hovered(app, rect) {
                t.surface_high
            } else {
                t.surface
            }))
        })
        .collect::<Vec<_>>();
    let mut state = ListState::default().with_selected(Some(app.search_field - start));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        Rect::new(inner.x, inner.y, inner.width, visible as u16),
        &mut state,
    );
    if inner.height >= 2 {
        frame.render_widget(
            Paragraph::new(if app.search_editing {
                "Enter save field · Esc cancel"
            } else {
                "↑↓ select · ←→ change · Enter edit · Ctrl+S save · Ctrl+D remove key"
            })
            .style(Style::default().fg(t.muted)),
            Rect::new(inner.x, inner.bottom() - 2, inner.width, 1),
        );
        frame.render_widget(
            Paragraph::new("Keys never authorize billing. No automatic provider fallback.")
                .style(Style::default().fg(t.muted)),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
    }
}

fn render_text_actions(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let mut area = Rect::new(0, 0, 24.min(frame.area().width), 6.min(frame.area().height));
    if let Some((x, y)) = app.text_actions_position {
        area.x = x.min(frame.area().right().saturating_sub(area.width));
        area.y = y
            .saturating_add(1)
            .min(frame.area().bottom().saturating_sub(area.height));
    } else {
        area = popup(frame, 24, 6);
    }
    artifacts.modal_rect = Some(area);
    frame.render_widget(Clear, area);
    let inner = popup_block("Selected text", t).inner(area);
    frame.render_widget(popup_block("Selected text", t), area);
    for (index, label) in ["Copy", "Quote"].into_iter().enumerate() {
        let rect = Rect::new(inner.x, inner.y + index as u16, inner.width, 1);
        let active = index == app.overlay_selection || hovered(app, rect);
        frame.render_widget(
            Paragraph::new(label).style(
                Style::default()
                    .fg(if active { t.text } else { t.muted })
                    .bg(if active { t.surface_high } else { t.surface }),
            ),
            rect,
        );
        artifacts.select_options.push((rect, index));
    }
}

fn render_conversation_actions(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let mut area = Rect::new(0, 0, 28.min(frame.area().width), 8.min(frame.area().height));
    if let Some((x, y)) = app.conversation_actions_position {
        area.x = x.min(frame.area().right().saturating_sub(area.width));
        area.y = y
            .saturating_add(1)
            .min(frame.area().bottom().saturating_sub(area.height));
    }
    artifacts.modal_rect = Some(area);
    frame.render_widget(Clear, area);
    let block = popup_block("Conversation", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    for (index, label) in ["Rename", "Delete", "Favourite", "Compress for Recall"]
        .into_iter()
        .enumerate()
    {
        let rect = Rect::new(inner.x, inner.y + index as u16, inner.width, 1);
        let active = index == app.overlay_selection || hovered(app, rect);
        frame.render_widget(
            Paragraph::new(label).style(
                Style::default()
                    .fg(if active { t.text } else { t.muted })
                    .bg(if active { t.surface_high } else { t.surface }),
            ),
            rect,
        );
        artifacts.select_options.push((rect, index));
    }
}

fn render_attachment_path(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 72, 9);
    frame.render_widget(Clear, area);
    let block = popup_block("Attach file from workspace", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let path = app.attachment_path_input.iter().collect::<String>();
    frame.render_widget(
        Paragraph::new(if path.is_empty() {
            "Path…"
        } else {
            path.as_str()
        })
        .style(
            Style::default()
                .fg(if path.is_empty() { t.muted } else { t.text })
                .bg(t.surface_high),
        ),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    frame.render_widget(
        Paragraph::new("Text, source/code, PNG, JPEG, GIF, or WebP")
            .style(Style::default().fg(t.muted)),
        Rect::new(inner.x, inner.y + 2, inner.width, 1),
    );
    frame.set_cursor_position((
        inner.x
            + path
                .chars()
                .count()
                .min(inner.width.saturating_sub(1) as usize) as u16,
        inner.y,
    ));
}

fn render_appearance(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let tr = |text| crate::i18n::tr(app.language, text);
    let area = popup(frame, 58, 29);
    frame.render_widget(Clear, area);
    let custom = app.appearance_draft.theme.is_custom();
    let mut items = vec![ListItem::new(Line::from(vec![
        Span::styled(format!("{:<22}", tr("Theme")), Style::default().fg(t.text)),
        Span::styled(
            app.appearance_draft.theme.label(),
            Style::default().fg(t.accent),
        ),
    ]))];
    if custom {
        items.extend(COLOR_NAMES.iter().zip(app.appearance_draft.values()).map(
            |(label, value)| {
                let transparent = value.eq_ignore_ascii_case("transparent");
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{label:<22}"), Style::default().fg(t.text)),
                    Span::styled(
                        if transparent { "·· " } else { "██ " },
                        Style::default().fg(if transparent {
                            t.muted
                        } else {
                            crate::theme::parse_hex(value).unwrap_or(t.muted)
                        }),
                    ),
                    Span::styled(
                        if transparent {
                            tr("Transparent")
                        } else {
                            value
                        },
                        Style::default().fg(t.accent),
                    ),
                ]))
            },
        ));
    }
    items.push(ListItem::new(Line::styled(
        "────────────────────────────────",
        Style::default().fg(t.surface_high),
    )));
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{:<22}", tr("Conversation layout")),
            Style::default().fg(t.text),
        ),
        Span::styled(
            app.appearance_draft.conversation_layout.label(),
            Style::default().fg(t.accent),
        ),
    ])));
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{:<22}", tr("Work activity panel")),
            Style::default().fg(t.text),
        ),
        Span::styled(
            if app.appearance_draft.work_activity_panel {
                tr("On")
            } else {
                tr("Off")
            },
            Style::default().fg(t.accent),
        ),
    ])));
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{:<22}", tr("Cost currency")),
            Style::default().fg(t.text),
        ),
        Span::styled(
            app.appearance_draft.cost_currency.label(),
            Style::default().fg(t.accent),
        ),
    ])));
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{:<22}", tr("Animations")),
            Style::default().fg(t.text),
        ),
        Span::styled(
            app.appearance_draft.animations.label(),
            Style::default().fg(t.accent),
        ),
    ])));
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{:<22}", tr("Icon style")),
            Style::default().fg(t.text),
        ),
        Span::styled(
            if app.appearance_draft.icon_style == crate::theme::IconStyle::None {
                "None · Preview: text only".into()
            } else {
                let preview = Icons::from_config(&app.appearance_draft);
                format!(
                    "{}{} · Preview: {} {} {}",
                    app.appearance_draft.icon_style.label(),
                    if app.appearance_draft.icon_style == crate::theme::IconStyle::NerdFont
                        && crate::icons::nerd_font_available()
                    {
                        " (detected)"
                    } else {
                        ""
                    },
                    preview.success(),
                    preview.tool(),
                    preview.search()
                )
            },
            Style::default().fg(t.accent),
        ),
    ])));
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{:<22}", tr("Sidebar width")),
            Style::default().fg(t.text),
        ),
        Span::styled(
            app.appearance_draft.sidebar_width.to_string(),
            Style::default().fg(t.accent),
        ),
    ])));
    for (label, enabled) in [
        (
            "Show message costs",
            app.appearance_draft.show_message_costs,
        ),
        ("Chat layout", app.appearance_draft.user_messages_right),
        ("Message info", app.appearance_draft.message_info),
        (
            "Chat and Work labels",
            app.appearance_draft.show_conversation_modes,
        ),
        (
            "Recents and Older",
            app.appearance_draft.group_conversations_by_age,
        ),
    ] {
        let value = if label == "Chat layout" {
            if enabled { "You right" } else { "You left" }
        } else if enabled {
            tr("On")
        } else {
            tr("Off")
        };
        items.push(ListItem::new(Line::from(vec![
            Span::styled(format!("{:<22}", tr(label)), Style::default().fg(t.text)),
            Span::styled(tr(value), Style::default().fg(t.accent)),
        ])));
    }
    let inner = popup_block(tr("Appearance"), t).inner(area);
    let item_count = items.len();
    items = items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            item.style(Style::default().bg(
                if hovered(
                    app,
                    Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                ) {
                    t.surface_high
                } else {
                    t.surface
                },
            ))
        })
        .collect();
    artifacts.overlay_rows.extend((0..item_count).map(|index| {
        (
            Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
            index,
        )
    }));
    let selected = app
        .select
        .as_ref()
        .filter(|select| select.parent == Overlay::Appearance)
        .map_or_else(|| animated_selection(app), |select| select.parent_selection);
    let mut state = ListState::default().with_selected(Some(selected));
    frame.render_stateful_widget(
        List::new(items)
            .block(popup_block(tr("Appearance"), t))
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}

fn render_quick_preset(frame: &mut Frame, app: &App, t: &Theme) {
    let icons = Icons::from_config(&app.theme_config);
    let area = popup(frame, 60, 20);
    frame.render_widget(Clear, area);
    let block = popup_block("Quick preset", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let query = app.preset_query.iter().collect::<String>();
    let needle = query.to_lowercase();
    let mut items = vec![ListItem::new(if icons.is_none() {
        "None  ·  keep model, clear system prompt"
    } else {
        "  None  ·  keep model, clear system prompt"
    })];
    items.extend(
        app.presets
            .iter()
            .filter(|p| p.name.to_lowercase().contains(&needle))
            .map(|p| {
                let marker = if app.default_preset == Some(p.id) {
                    icons.decorate(icons.pinned(), "")
                } else if icons.is_none() {
                    String::new()
                } else {
                    "  ".into()
                };
                ListItem::new(format!("{marker}{}  ·  {}", p.name, p.model))
            }),
    );
    let mut state = ListState::default().with_selected(Some(animated_selection(app)));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        Rect::new(
            inner.x,
            inner.y + 2,
            inner.width,
            inner.height.saturating_sub(2),
        ),
        &mut state,
    );
    frame.render_widget(
        Paragraph::new(format!("Search: {query}"))
            .style(Style::default().fg(t.accent).bg(t.surface_high)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
}

fn render_presets(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let icons = Icons::from_config(&app.theme_config);
    let area = popup(frame, 64, 20);
    frame.render_widget(Clear, area);
    let inner = popup_block("Presets", t).inner(area);
    let items = if app.presets.is_empty() {
        vec![ListItem::new("No presets yet — press N to create one")]
    } else {
        app.presets
            .iter()
            .enumerate()
            .map(|(index, p)| {
                let marker = if app.default_preset == Some(p.id) {
                    icons.decorate(icons.pinned(), "")
                } else if icons.is_none() {
                    String::new()
                } else {
                    "  ".into()
                };
                ListItem::new(format!("{marker}{}  ·  {}", p.name, p.model)).style(
                    Style::default().bg(
                        if hovered(
                            app,
                            Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                        ) {
                            t.surface_high
                        } else {
                            t.surface
                        },
                    ),
                )
            })
            .collect()
    };
    artifacts
        .overlay_rows
        .extend((0..app.presets.len()).map(|index| {
            (
                Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                index,
            )
        }));
    let mut state = ListState::default()
        .with_selected((!app.presets.is_empty()).then_some(app.overlay_selection));
    frame.render_stateful_widget(
        List::new(items)
            .block(popup_block("Presets", t))
            .highlight_symbol(selection_symbol(app))
            .highlight_style(
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_high)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}

fn render_preset_edit(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 72, 34);
    frame.render_widget(Clear, area);
    let block = popup_block(
        if app.editing_preset.is_some() {
            "Edit preset"
        } else {
            "New preset"
        },
        t,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let label = |index, text| {
        let marker = field_marker(app, app.preset_field == index, app.preset_editing);
        if app.preset_field == index {
            Line::styled(
                format!("{marker}{text}"),
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            )
        } else {
            Line::styled(format!("{marker}{text}"), Style::default().fg(t.muted))
        }
    };
    frame.render_widget(
        Paragraph::new(vec![
            label(0, "Name"),
            Line::styled(
                format!("  {}", app.preset_draft.name),
                Style::default().fg(t.text),
            ),
            Line::from(""),
            label(1, "Model"),
            Line::styled(
                format!("  {}", app.preset_draft.model),
                Style::default().fg(t.text),
            ),
            Line::from(""),
            label(2, "System prompt"),
        ]),
        Rect::new(inner.x, inner.y, inner.width, 7),
    );
    let prompt_box_area = Rect::new(inner.x + 1, inner.y + 7, inner.width.saturating_sub(2), 8);
    let prompt_focused = app.preset_field == 2;
    let prompt_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if prompt_focused {
            t.accent
        } else {
            t.surface_high
        }))
        .style(Style::default().bg(t.surface_high))
        .padding(Padding::horizontal(1))
        .title(Line::from(vec![
            Span::styled(
                if prompt_focused {
                    format!(
                        " {} ",
                        Icons::from_config(&app.theme_config)
                            .decorate(Icons::from_config(&app.theme_config).active(), "Prompt")
                    )
                } else {
                    " Prompt ".into()
                },
                Style::default()
                    .fg(if prompt_focused { t.accent } else { t.muted })
                    .add_modifier(if app.preset_editing && prompt_focused {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(
                format!("{} chars ", app.preset_draft.system_prompt.chars().count()),
                Style::default().fg(t.muted),
            ),
        ]));
    let prompt_area = prompt_block.inner(prompt_box_area);
    frame.render_widget(prompt_block, prompt_box_area);
    let prompt_chars = app.preset_draft.system_prompt.chars().collect::<Vec<_>>();
    let prompt_cursor = app.preset_prompt_cursor.min(prompt_chars.len());
    let (prompt_row, prompt_column) =
        visual_cursor(&prompt_chars, prompt_cursor, prompt_area.width as usize);
    let prompt_scroll = prompt_row.saturating_sub(prompt_area.height.saturating_sub(1) as usize);
    frame.render_widget(
        Paragraph::new(styled_editor_text(
            &prompt_chars,
            app.preset_prompt_selection_range(),
            prompt_area.width as usize,
            Style::default().fg(t.text).bg(t.surface_high),
            Style::default().fg(t.background).bg(t.accent),
        ))
        .scroll((prompt_scroll as u16, 0)),
        prompt_area,
    );
    let access_help = match app.preset_draft.memory_access {
        crate::app::MemoryAccess::None => "disabled",
        crate::app::MemoryAccess::Low => "search only",
        crate::app::MemoryAccess::Medium => "confirm changes",
        crate::app::MemoryAccess::High => "full access",
    };
    let filesystem_help = match app.preset_draft.filesystem_access {
        crate::app::FilesystemAccess::None => "no filesystem tools",
        crate::app::FilesystemAccess::Low => "read only",
        crate::app::FilesystemAccess::Medium => "confirm writes",
        crate::app::FilesystemAccess::High => "workspace writes",
    };
    let computer_help = match app.preset_draft.computer_access {
        crate::app::ComputerAccess::None => "no screen access",
        crate::app::ComputerAccess::View => "screenshots and window inspection",
        crate::app::ComputerAccess::Interact => "screen, mouse, keyboard, and windows",
    };
    frame.render_widget(
        Paragraph::new(vec![
            label(3, "Maximum tool rounds"),
            Line::styled(
                format!("  {}", app.preset_draft.max_tool_rounds),
                Style::default().fg(t.text),
            ),
            Line::from(""),
            label(4, "Memory access"),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    app.preset_draft.memory_access.label(),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" · {access_help}"), Style::default().fg(t.muted)),
            ]),
            Line::from(""),
            label(5, "Filesystem access · Work only"),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    app.preset_draft.filesystem_access.label(),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" · {filesystem_help}"),
                    Style::default().fg(t.muted),
                ),
            ]),
            Line::from(""),
            label(6, "Computer access · Work only"),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    app.preset_draft.computer_access.label(),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" · {computer_help}"), Style::default().fg(t.muted)),
            ]),
        ]),
        Rect::new(inner.x, inner.y + 15, inner.width, 11),
    );
    frame.render_widget(
        Paragraph::new(vec![
            label(7, "Conversation icon"),
            Line::styled(
                format!(
                    "  {}",
                    if app.preset_draft.icon.is_empty() {
                        "Use preset initial"
                    } else {
                        app.preset_draft.icon.as_str()
                    }
                ),
                Style::default().fg(t.text),
            ),
        ]),
        Rect::new(inner.x, inner.y + 26, inner.width, 2),
    );
    if app.preset_editing {
        if app.preset_field == 0 {
            frame.set_cursor_position((
                inner.x
                    + 2
                    + app
                        .preset_draft
                        .name
                        .chars()
                        .count()
                        .min(inner.width.saturating_sub(3) as usize) as u16,
                inner.y + 1,
            ));
        } else if app.preset_field == 2 {
            frame.set_cursor_position((
                prompt_area.x
                    + prompt_column.min(prompt_area.width.saturating_sub(1) as usize) as u16,
                prompt_area.y + (prompt_row - prompt_scroll) as u16,
            ));
        }
    }
}

fn render_memories(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let area = popup(frame, 116, 36);
    frame.render_widget(Clear, area);
    let block = popup_block("Memory Manager", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let columns = Layout::horizontal([
        Constraint::Length(inner.width.min(34).max(24)),
        Constraint::Length(1),
        Constraint::Min(24),
    ])
    .split(inner);
    let left = columns[0];
    frame.render_widget(
        Block::default()
            .borders(Borders::RIGHT)
            .border_style(Style::default().fg(t.muted)),
        Rect::new(columns[1].x, inner.y, 1, inner.height),
    );

    let query = app.memory_query.iter().collect::<String>();
    let search_area = Rect::new(left.x, left.y, left.width.saturating_sub(1), 3);
    let search = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.accent))
        .style(Style::default().bg(t.surface));
    let search_inner = search.inner(search_area);
    artifacts.memory_search_inner = Some(search_inner);
    let cursor = app.memory_query_cursor.min(app.memory_query.len());
    let available = search_inner.width.saturating_sub(1).max(1) as usize;
    let mut view_start = 0;
    while view_start < cursor
        && app.memory_query[view_start..cursor]
            .iter()
            .collect::<String>()
            .width()
            > available
    {
        view_start += 1;
    }
    artifacts.memory_query_view_start = view_start;
    let selection = app.memory_query_selection_range();
    let mut shown_width = 0;
    let mut spans = Vec::new();
    for (index, character) in app.memory_query.iter().enumerate().skip(view_start) {
        let width = character.width().unwrap_or(0);
        if shown_width + width > available {
            break;
        }
        shown_width += width;
        let selected = selection
            .as_ref()
            .is_some_and(|range| range.contains(&index));
        spans.push(Span::styled(
            character.to_string(),
            if selected {
                Style::default().fg(t.surface).bg(t.accent)
            } else {
                Style::default().fg(t.text).bg(t.surface)
            },
        ));
    }
    frame.render_widget(
        Paragraph::new(if query.is_empty() {
            Line::styled("Search memories…", Style::default().fg(t.muted))
        } else {
            Line::from(spans)
        })
        .block(search),
        search_area,
    );
    let cursor_width = app.memory_query[view_start..cursor]
        .iter()
        .collect::<String>()
        .width()
        .min(available);
    frame.set_cursor_position((search_inner.x + cursor_width as u16, search_inner.y));
    frame.render_widget(
        Paragraph::new(format!("{} Total Memories", app.memory_total))
            .style(Style::default().fg(t.muted)),
        Rect::new(left.x + 1, left.y + 3, left.width.saturating_sub(3), 1),
    );

    let cards = Rect::new(
        left.x,
        left.y + 5,
        left.width.saturating_sub(1),
        left.height.saturating_sub(6),
    );
    artifacts.memory_list_rect = Some(cards);
    if app.memories.is_empty() {
        frame.render_widget(
            Paragraph::new("No matching memories\n\nCtrl+N  add a memory")
                .alignment(Alignment::Center)
                .style(Style::default().fg(t.muted)),
            cards,
        );
    } else {
        let card_height = 5_u16;
        let visible = usize::from((cards.height / card_height).max(1));
        artifacts.memory_list_visible = visible;
        let maximum_start = app.memories.len().saturating_sub(visible);
        let start = app.memory_list_offset.min(maximum_start);
        let card_width = cards.width.saturating_sub(1);
        for (visible_row, (index, memory)) in app
            .memories
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .enumerate()
        {
            let rect = Rect::new(
                cards.x,
                cards.y + visible_row as u16 * card_height,
                card_width,
                card_height,
            );
            artifacts.memory_card_regions.push((rect, index));
            let selected = app.memory_selected && index == app.overlay_selection;
            let matched = !query.is_empty()
                && format!(
                    "{} {} {} {}",
                    memory.generated.short_title,
                    memory.content,
                    memory.keywords.join(" "),
                    memory.kind
                )
                .to_lowercase()
                .contains(&query.to_lowercase());
            let border = if selected || matched {
                t.accent
            } else {
                t.muted
            };
            let is_hovered = hovered(app, rect);
            let background = if is_hovered {
                t.surface_high
            } else {
                t.surface
            };
            let title_style = Style::default()
                .fg(if selected || matched {
                    t.accent
                } else {
                    t.text
                })
                .bg(background)
                .add_modifier(Modifier::BOLD);
            let preview_width = rect.width.saturating_sub(4) as usize;
            let preview = memory_preview(&memory.content, preview_width, 2);
            let mut lines = vec![Line::from(vec![
                Span::styled(format!("{} ", memory.generated.emoji), title_style),
                Span::styled(memory.generated.short_title.clone(), title_style),
            ])];
            lines.extend(
                preview
                    .into_iter()
                    .map(|line| Line::styled(line, Style::default().fg(t.muted).bg(background))),
            );
            frame.render_widget(
                Paragraph::new(lines).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(border))
                        .style(Style::default().bg(background))
                        .padding(Padding::horizontal(1)),
                ),
                rect,
            );
        }
        let scrollbar_rect = Rect::new(cards.right().saturating_sub(1), cards.y, 1, cards.height);
        artifacts.memory_scrollbar_rect = Some(scrollbar_rect);
        let mut scrollbar_state = ScrollbarState::new(app.memories.len())
            .position(start)
            .viewport_content_length(visible);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("█")
                .track_symbol(Some("│"))
                .begin_symbol(None)
                .end_symbol(None)
                .thumb_style(t.accent)
                .track_style(t.surface_high),
            scrollbar_rect,
            &mut scrollbar_state,
        );
    }

    let right = columns[2];
    frame.render_widget(
        Paragraph::new("Memory star-map")
            .style(Style::default().fg(t.text).add_modifier(Modifier::BOLD)),
        Rect::new(right.x + 1, right.y, right.width.saturating_sub(2), 1),
    );
    let map = Rect::new(
        right.x + 1,
        right.y + 2,
        right.width.saturating_sub(2),
        right.height.saturating_sub(2),
    );
    artifacts.memory_map_rect = Some(map);
    render_memory_map(frame, app, t, artifacts, map);
}

fn render_memory_map(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
    map: Rect,
) {
    if map.width < 3 || map.height < 3 {
        return;
    }
    // Relationship lines and rounded borders are written directly into the
    // terminal buffer. Clear the complete viewport immediately before drawing
    // the current map so cells from a previous pan/selection cannot survive.
    frame.render_widget(Clear, map);
    frame.render_widget(Block::default().style(Style::default().bg(t.surface)), map);
    let nodes = memory_node_layouts(app, map);
    let mut blocked = std::collections::HashSet::new();
    for node in &nodes {
        for x in node.rect.x..node.rect.right() {
            blocked.insert((x, node.rect.y));
        }
    }

    let mut connections = std::collections::HashMap::<(u16, u16), u8>::new();
    if app.memory_selected
        && let Some(selected) = app.memories.get(app.overlay_selection)
        && let Some(source) = nodes
            .iter()
            .find(|node| node.index == app.overlay_selection)
    {
        for related_id in &selected.generated.related_ids {
            let Some(target_index) = app
                .memories
                .iter()
                .position(|memory| &memory.id == related_id)
            else {
                continue;
            };
            let Some(target) = nodes.iter().find(|node| node.index == target_index) else {
                continue;
            };
            if let Some(route) = route_memory_connection(map, &blocked, source.rect, target.rect) {
                add_connection_route(&mut connections, &route);
            }
        }
    }
    let mut star_blocked = blocked.clone();
    star_blocked.extend(connections.keys().copied());
    render_memory_stars(frame, app, t, map, &star_blocked);
    let connection_style = Style::default()
        .fg(blend_color(t.surface, t.accent, 0.62))
        .bg(t.surface);
    for ((x, y), directions) in &connections {
        put_map_cell(
            frame,
            map,
            i32::from(*x),
            i32::from(*y),
            connection_glyph(*directions),
            connection_style,
        );
    }

    for node in nodes {
        artifacts.memory_node_regions.push((node.rect, node.index));
        let selected = app.memory_selected && node.index == app.overlay_selection;
        let is_hovered = hovered(app, node.rect);
        frame.render_widget(
            Paragraph::new(node.label).style(
                Style::default()
                    .fg(if selected { t.accent } else { t.text })
                    .bg(if selected || is_hovered {
                        t.surface_high
                    } else {
                        t.surface
                    })
                    .add_modifier(if selected {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            node.rect,
        );
    }
}

#[derive(Debug, Clone)]
struct MemoryNodeLayout {
    index: usize,
    rect: Rect,
    label: String,
}

fn memory_node_layouts(app: &App, map: Rect) -> Vec<MemoryNodeLayout> {
    let center_x = i32::from(map.x) + i32::from(map.width) / 2;
    let center_y = i32::from(map.y) + i32::from(map.height) / 2;
    app.memories
        .iter()
        .enumerate()
        .filter_map(|(index, memory)| {
            let screen_x = center_x + memory.map.x - app.memory_map_center_x;
            let screen_y = center_y + memory.map.y - app.memory_map_center_y;
            if screen_x < i32::from(map.x)
                || screen_x >= i32::from(map.right())
                || screen_y < i32::from(map.y)
                || screen_y >= i32::from(map.bottom())
            {
                return None;
            }
            let full_label = format!(
                "{} {}",
                memory.generated.emoji, memory.generated.short_title
            );
            let full_width = UnicodeWidthStr::width(full_label.as_str()).max(1) as i32;
            let ideal_x = screen_x - full_width / 2;
            let visible_left = ideal_x.max(i32::from(map.x));
            let visible_right = ideal_x
                .saturating_add(full_width)
                .min(i32::from(map.right()));
            let available_width = visible_right.saturating_sub(visible_left) as usize;
            if available_width == 0 {
                return None;
            }
            // Keep the node anchored to its world position. Near an edge the
            // label becomes shorter instead of sliding inward and appearing to
            // detach from the memory's actual map coordinate.
            let label = truncate_display_width(&full_label, available_width);
            let width = UnicodeWidthStr::width(label.as_str()).max(1) as u16;
            let x = visible_left as u16;
            Some(MemoryNodeLayout {
                index,
                rect: Rect::new(x, screen_y as u16, width, 1),
                label,
            })
        })
        .collect()
}

fn truncate_display_width(value: &str, maximum: usize) -> String {
    if maximum == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(value) <= maximum {
        return value.to_owned();
    }
    if maximum == 1 {
        return "…".into();
    }
    let mut result = String::new();
    let target = maximum - 1;
    for character in value.chars() {
        let width = UnicodeWidthChar::width(character).unwrap_or(0);
        if UnicodeWidthStr::width(result.as_str()) + width > target {
            break;
        }
        result.push(character);
    }
    result.push('…');
    result
}

const NORTH: u8 = 1;
const EAST: u8 = 2;
const SOUTH: u8 = 4;
const WEST: u8 = 8;

#[derive(Debug, Clone, Copy)]
struct MemoryPort {
    cell: (u16, u16),
    attachment: u8,
}

#[derive(Debug, Clone)]
struct MemoryConnectionRoute {
    cells: Vec<(u16, u16)>,
    start_attachment: u8,
    end_attachment: u8,
}

fn memory_ports(rect: Rect, map: Rect) -> Vec<MemoryPort> {
    let center = rect.x + rect.width / 2;
    let mut ports = Vec::with_capacity(4);
    if rect.x > map.x {
        ports.push(MemoryPort {
            cell: (rect.x - 1, rect.y),
            attachment: EAST,
        });
    }
    if rect.right() < map.right() {
        ports.push(MemoryPort {
            cell: (rect.right(), rect.y),
            attachment: WEST,
        });
    }
    if rect.y > map.y {
        ports.push(MemoryPort {
            cell: (center, rect.y - 1),
            attachment: SOUTH,
        });
    }
    if rect.bottom() < map.bottom() {
        ports.push(MemoryPort {
            cell: (center, rect.bottom()),
            attachment: NORTH,
        });
    }
    ports
}

fn route_memory_connection(
    map: Rect,
    blocked: &std::collections::HashSet<(u16, u16)>,
    source: Rect,
    target: Rect,
) -> Option<MemoryConnectionRoute> {
    let mut best: Option<MemoryConnectionRoute> = None;
    for start in memory_ports(source, map) {
        if blocked.contains(&start.cell) {
            continue;
        }
        for end in memory_ports(target, map) {
            if blocked.contains(&end.cell) {
                continue;
            }
            let Some(cells) = memory_grid_path(map, blocked, start.cell, end.cell) else {
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|current| cells.len() < current.cells.len())
            {
                best = Some(MemoryConnectionRoute {
                    cells,
                    start_attachment: start.attachment,
                    end_attachment: end.attachment,
                });
            }
        }
    }
    best
}

fn memory_grid_path(
    map: Rect,
    blocked: &std::collections::HashSet<(u16, u16)>,
    start: (u16, u16),
    end: (u16, u16),
) -> Option<Vec<(u16, u16)>> {
    let index = |point: (u16, u16)| {
        usize::from(point.1 - map.y) * usize::from(map.width) + usize::from(point.0 - map.x)
    };
    let point = |index: usize| {
        (
            map.x + (index % usize::from(map.width)) as u16,
            map.y + (index / usize::from(map.width)) as u16,
        )
    };
    let mut previous = vec![usize::MAX; usize::from(map.width) * usize::from(map.height)];
    let start_index = index(start);
    previous[start_index] = start_index;
    let mut queue = std::collections::VecDeque::from([start]);
    while let Some(current) = queue.pop_front() {
        if current == end {
            break;
        }
        let mut neighbors = Vec::with_capacity(4);
        if current.0 < end.0 && current.0 + 1 < map.right() {
            neighbors.push((current.0 + 1, current.1));
        }
        if current.0 > end.0 && current.0 > map.x {
            neighbors.push((current.0 - 1, current.1));
        }
        if current.1 < end.1 && current.1 + 1 < map.bottom() {
            neighbors.push((current.0, current.1 + 1));
        }
        if current.1 > end.1 && current.1 > map.y {
            neighbors.push((current.0, current.1 - 1));
        }
        for neighbor in [
            (current.0.saturating_add(1), current.1),
            (current.0.saturating_sub(1), current.1),
            (current.0, current.1.saturating_add(1)),
            (current.0, current.1.saturating_sub(1)),
        ] {
            if !neighbors.contains(&neighbor) {
                neighbors.push(neighbor);
            }
        }
        for neighbor in neighbors {
            if neighbor.0 < map.x
                || neighbor.0 >= map.right()
                || neighbor.1 < map.y
                || neighbor.1 >= map.bottom()
                || blocked.contains(&neighbor)
            {
                continue;
            }
            let neighbor_index = index(neighbor);
            if previous[neighbor_index] != usize::MAX {
                continue;
            }
            previous[neighbor_index] = index(current);
            queue.push_back(neighbor);
        }
    }
    let end_index = index(end);
    if previous[end_index] == usize::MAX {
        return None;
    }
    let mut path = vec![end];
    let mut cursor = end_index;
    while cursor != start_index {
        cursor = previous[cursor];
        path.push(point(cursor));
    }
    path.reverse();
    Some(path)
}

fn add_connection_route(
    cells: &mut std::collections::HashMap<(u16, u16), u8>,
    route: &MemoryConnectionRoute,
) {
    if let Some(first) = route.cells.first() {
        *cells.entry(*first).or_default() |= route.start_attachment;
    }
    if let Some(last) = route.cells.last() {
        *cells.entry(*last).or_default() |= route.end_attachment;
    }
    for pair in route.cells.windows(2) {
        let (forward, backward) = directions_between(pair[0], pair[1]);
        *cells.entry(pair[0]).or_default() |= forward;
        *cells.entry(pair[1]).or_default() |= backward;
    }
}

fn directions_between(from: (u16, u16), to: (u16, u16)) -> (u8, u8) {
    if to.0 > from.0 {
        (EAST, WEST)
    } else if to.0 < from.0 {
        (WEST, EAST)
    } else if to.1 > from.1 {
        (SOUTH, NORTH)
    } else {
        (NORTH, SOUTH)
    }
}

fn connection_glyph(directions: u8) -> &'static str {
    match directions & 0b1111 {
        0b1010 => "─",
        0b0101 => "│",
        0b0110 => "┌",
        0b1100 => "┐",
        0b0011 => "└",
        0b1001 => "┘",
        0b0111 => "├",
        0b1101 => "┤",
        0b1110 => "┬",
        0b1011 => "┴",
        0b1111 => "┼",
        NORTH | SOUTH => "│",
        _ => "─",
    }
}

fn render_memory_stars(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    map: Rect,
    blocked: &std::collections::HashSet<(u16, u16)>,
) {
    let tick = if app.theme_config.animations == crate::theme::AnimationLevel::Full {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
            / MEMORY_STAR_FRAME_MS
    } else {
        0
    };
    for (x, y, symbol, strength) in memory_star_cells(
        app.theme_config.animations,
        map,
        blocked,
        (app.memory_map_center_x, app.memory_map_center_y),
        tick,
    ) {
        put_map_cell(
            frame,
            map,
            i32::from(x),
            i32::from(y),
            symbol,
            Style::default()
                .fg(blend_color(t.surface, t.muted, strength))
                .bg(t.surface),
        );
    }
}

const MEMORY_STAR_FRAME_MS: u64 = 50;
const MEMORY_STAR_DENSITY: u64 = 100;
const MEMORY_STAR_FADE_FRAMES: u64 = 14;
const MEMORY_STAR_LINGER_FRAMES: u64 = 10;
const MEMORY_STAR_CYCLE_FRAMES: u64 = 70;

fn memory_star_cells(
    animation: crate::theme::AnimationLevel,
    map: Rect,
    blocked: &std::collections::HashSet<(u16, u16)>,
    world_center: (i32, i32),
    tick: u64,
) -> Vec<(u16, u16, &'static str, f32)> {
    if animation == crate::theme::AnimationLevel::Off {
        return Vec::new();
    }
    let screen_center_x = i32::from(map.x) + i32::from(map.width) / 2;
    let screen_center_y = i32::from(map.y) + i32::from(map.height) / 2;
    let mut stars = Vec::new();
    for y in map.y..map.bottom() {
        for x in map.x..map.right() {
            if blocked.contains(&(x, y)) {
                continue;
            }
            let world_x = world_center
                .0
                .saturating_add(i32::from(x).saturating_sub(screen_center_x));
            let world_y = world_center
                .1
                .saturating_add(i32::from(y).saturating_sub(screen_center_y));
            let seed = memory_star_seed(world_x, world_y);
            if seed % MEMORY_STAR_DENSITY != 0 {
                continue;
            }
            let Some(strength) = memory_star_strength(animation, seed, tick) else {
                continue;
            };
            let symbol = memory_star_symbol(seed);
            stars.push((x, y, symbol, strength));
        }
    }
    stars
}

fn memory_star_seed(x: i32, y: i32) -> u64 {
    let x = u64::from(x as u32).wrapping_mul(0x9e3779b97f4a7c15);
    let y = u64::from(y as u32).wrapping_mul(0xbf58476d1ce4e5b9);
    splitmix64(x ^ y.rotate_left(29))
}

fn memory_star_symbol(seed: u64) -> &'static str {
    [".", "·", "˙"][((seed >> 8) % 3) as usize]
}

fn memory_star_strength(
    animation: crate::theme::AnimationLevel,
    seed: u64,
    tick: u64,
) -> Option<f32> {
    if animation == crate::theme::AnimationLevel::Off {
        return None;
    }
    if animation == crate::theme::AnimationLevel::Reduced {
        return Some(0.3);
    }
    let phase = (tick + (seed >> 16) % MEMORY_STAR_CYCLE_FRAMES) % MEMORY_STAR_CYCLE_FRAMES;
    let fade_out_start = MEMORY_STAR_FADE_FRAMES + MEMORY_STAR_LINGER_FRAMES;
    let visible_end = fade_out_start + MEMORY_STAR_FADE_FRAMES;
    let amount = if phase < MEMORY_STAR_FADE_FRAMES {
        (phase + 1) as f32 / MEMORY_STAR_FADE_FRAMES as f32
    } else if phase < fade_out_start {
        1.0
    } else if phase < visible_end {
        (visible_end - phase) as f32 / MEMORY_STAR_FADE_FRAMES as f32
    } else {
        return None;
    };
    let smooth = amount * amount * (3.0 - 2.0 * amount);
    Some(smooth * 0.62)
}

fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e3779b97f4a7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

fn put_map_cell(frame: &mut Frame, map: Rect, x: i32, y: i32, symbol: &str, style: Style) {
    if x < i32::from(map.x)
        || x >= i32::from(map.right())
        || y < i32::from(map.y)
        || y >= i32::from(map.bottom())
    {
        return;
    }
    if let Some(cell) = frame.buffer_mut().cell_mut((x as u16, y as u16)) {
        cell.set_symbol(symbol).set_style(style);
    }
}

fn memory_preview(content: &str, width: usize, lines: usize) -> Vec<String> {
    let content = content.replace('\n', " ");
    let mut chars = content.chars();
    (0..lines)
        .filter_map(|line| {
            let mut value = chars.by_ref().take(width.max(1)).collect::<String>();
            if value.is_empty() {
                return None;
            }
            if line + 1 == lines && chars.clone().next().is_some() && value.len() >= 1 {
                value.pop();
                value.push('…');
            }
            Some(value)
        })
        .collect()
}

fn render_memory_edit(frame: &mut Frame, app: &App, t: &Theme, artifacts: &mut RenderArtifacts) {
    let area = popup(frame, 84, 32);
    frame.render_widget(Clear, area);
    let block = popup_block(
        if app.editing_memory.is_some() {
            "Edit memory"
        } else {
            "New memory"
        },
        t,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let control_style = |field, rect| {
        let selected = app.memory_field == field;
        let is_hovered = hovered(app, rect);
        Style::default()
            .fg(if selected { t.accent } else { t.text })
            .bg(if selected || is_hovered {
                t.surface_high
            } else {
                t.surface
            })
            .add_modifier(if selected {
                Modifier::BOLD
            } else {
                Modifier::empty()
            })
    };
    let title = Rect::new(inner.x, inner.y, inner.width, 1);
    let emoji = if app.memory_draft.generated.emoji.is_empty() {
        "◇"
    } else {
        &app.memory_draft.generated.emoji
    };
    let emoji_width = (UnicodeWidthStr::width(emoji) + 1).min(title.width as usize) as u16;
    let emoji_rect = Rect::new(title.x, title.y, emoji_width, 1);
    let raw_title = if app.memory_draft.generated.short_title.is_empty() {
        "Untitled memory"
    } else {
        &app.memory_draft.generated.short_title
    };
    let title_text =
        truncate_display_width(raw_title, title.width.saturating_sub(emoji_width) as usize);
    let title_width = UnicodeWidthStr::width(title_text.as_str()) as u16;
    let title_rect = Rect::new(title.x + emoji_width, title.y, title_width, 1);
    artifacts.memory_editor_regions.push((emoji_rect, 0));
    artifacts.memory_editor_regions.push((title_rect, 1));
    frame.render_widget(
        Paragraph::new(format!("{emoji} ")).style(control_style(0, emoji_rect)),
        emoji_rect,
    );
    frame.render_widget(
        Paragraph::new(title_text).style(control_style(1, title_rect)),
        title_rect,
    );
    frame.render_widget(
        Paragraph::new("─".repeat(inner.width as usize)).style(Style::default().fg(t.muted)),
        Rect::new(inner.x, inner.y + 2, inner.width, 1),
    );
    let content = Rect::new(inner.x, inner.y + 4, inner.width, 7);
    artifacts.memory_editor_regions.push((content, 2));
    let content_active = app.memory_field == 2 || hovered(app, content);
    frame.render_widget(
        Paragraph::new(app.memory_draft.content.clone())
            .wrap(Wrap { trim: false })
            .style(control_style(2, content))
            .block(
                Block::default()
                    .title(" Memory content ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(if content_active {
                        t.accent
                    } else {
                        t.muted
                    })),
            ),
        content,
    );
    frame.render_widget(
        Paragraph::new("─".repeat(inner.width as usize)).style(Style::default().fg(t.muted)),
        Rect::new(inner.x, inner.y + 12, inner.width, 1),
    );
    let metadata = Rect::new(inner.x, inner.y + 14, inner.width, 3);
    let importance_text = format!("importance: {}", app.memory_draft.importance);
    let importance_rect = Rect::new(
        metadata.x,
        metadata.y,
        UnicodeWidthStr::width(importance_text.as_str()) as u16,
        1,
    );
    let scope_text = format!("scope: {}", app.memory_draft.scope);
    let scope_rect = Rect::new(
        metadata.x,
        metadata.y + 1,
        UnicodeWidthStr::width(scope_text.as_str()) as u16,
        1,
    );
    let type_text = format!("type: {}", app.memory_draft.kind);
    let type_rect = Rect::new(
        scope_rect.right().saturating_add(4),
        metadata.y + 1,
        UnicodeWidthStr::width(type_text.as_str()) as u16,
        1,
    );
    artifacts
        .memory_editor_regions
        .extend([(importance_rect, 5), (scope_rect, 3), (type_rect, 4)]);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(importance_text, control_style(5, importance_rect)),
                Span::raw(format!(
                    "    confidence: {:.0}%    status: {}    reinforced: {}×",
                    app.memory_draft.confidence * 100.0,
                    app.memory_draft.status,
                    app.memory_draft.reinforcement_count
                )),
            ]),
            Line::from(vec![
                Span::styled(scope_text, control_style(3, scope_rect)),
                Span::raw("    "),
                Span::styled(type_text, control_style(4, type_rect)),
            ]),
        ])
        .style(Style::default().fg(t.text)),
        metadata,
    );
    frame.render_widget(
        Paragraph::new("─".repeat(inner.width as usize)).style(Style::default().fg(t.muted)),
        Rect::new(inner.x, inner.y + 17, inner.width, 1),
    );
    let keywords = Rect::new(inner.x, inner.y + 19, inner.width, 3);
    artifacts.memory_editor_regions.push((keywords, 6));
    let keywords_active = app.memory_field == 6 || hovered(app, keywords);
    frame.render_widget(
        Paragraph::new(app.memory_keywords_input.clone())
            .wrap(Wrap { trim: false })
            .style(control_style(6, keywords))
            .block(
                Block::default()
                    .title(" keywords ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(if keywords_active {
                        t.accent
                    } else {
                        t.muted
                    })),
            ),
        keywords,
    );
    let buttons = Layout::horizontal([
        Constraint::Ratio(1, 3),
        Constraint::Ratio(1, 3),
        Constraint::Ratio(1, 3),
    ])
    .split(Rect::new(
        inner.x,
        inner.bottom().saturating_sub(3),
        inner.width,
        3,
    ));
    for (index, (label, field)) in [("Go to conversation", 7_usize), ("Delete", 8), ("Save", 9)]
        .into_iter()
        .enumerate()
    {
        let rect = buttons[index];
        artifacts.memory_editor_regions.push((rect, field));
        let active = app.memory_field == field || hovered(app, rect);
        frame.render_widget(
            Paragraph::new(label)
                .alignment(Alignment::Center)
                .style(control_style(field, rect))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(if active { t.accent } else { t.muted })),
                ),
            rect,
        );
    }
}

fn render_memory_delete_confirm(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let area = popup(frame, 54, 9);
    artifacts.modal_rect = Some(area);
    frame.render_widget(Clear, area);
    let block = popup_block("Forget this memory?", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(format!(
            "{} {}\n\nThis removes its map position and relationships.\nEnter/Y confirm · Esc/N cancel",
            app.memory_draft.generated.emoji, app.memory_draft.generated.short_title
        ))
        .alignment(Alignment::Center)
        .style(Style::default().fg(t.text)),
        inner,
    );
}
fn render_memory_confirm(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 56, 9);
    frame.render_widget(Clear, area);
    let block = popup_block("Allow memory change?", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let description = app
        .memory_confirmation
        .as_ref()
        .map(|c| c.description.as_str())
        .unwrap_or("Memory change");
    frame.render_widget(
        Paragraph::new(format!("{description}\n\nEnter/Y allow · N/Esc decline"))
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(t.text)),
        inner,
    );
}
fn render_filesystem_confirm(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let Some(confirm) = app.filesystem_confirmation.as_ref() else {
        return;
    };
    let mut content = vec![
        Line::styled("RECA Wants to edit this:", Style::default().fg(t.muted)),
        Line::from(""),
        Line::styled(
            confirm.action.clone(),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            format!("{} · {}", confirm.operation, confirm.path),
            Style::default().fg(t.muted),
        ),
        Line::from(""),
        Line::styled("Preview", Style::default().fg(t.muted)),
    ];
    content.extend(
        confirm
            .preview
            .lines()
            .map(|line| Line::styled(line.to_owned(), Style::default().fg(t.text))),
    );
    render_confirmation_prompt(frame, app, t, artifacts, 88, 24, content);
}

fn render_command_confirm(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    let Some(confirm) = app.command_confirmation.as_ref() else {
        return;
    };
    let content = vec![
        Line::styled("RECA Wants to run this:", Style::default().fg(t.muted)),
        Line::from(""),
        Line::styled(
            confirm.command.clone(),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Line::from(""),
        Line::styled("Working directory", Style::default().fg(t.muted)),
        Line::styled(confirm.cwd.clone(), Style::default().fg(t.text)),
    ];
    render_confirmation_prompt(frame, app, t, artifacts, 88, 16, content);
}

fn render_confirmation_prompt(
    frame: &mut Frame,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
    width: u16,
    height: u16,
    content: Vec<Line<'static>>,
) {
    let area = popup_above(frame, width, height, artifacts.composer_rect);
    artifacts.modal_rect = Some(area);
    artifacts.select_options.clear();
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.muted))
        .style(Style::default().bg(t.surface))
        .padding(Padding::new(2, 2, 1, 1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let columns = Layout::horizontal([
        Constraint::Ratio(1, 2),
        Constraint::Length(2),
        Constraint::Ratio(1, 2),
    ])
    .split(inner);
    frame.render_widget(
        Paragraph::new(content)
            .wrap(Wrap { trim: false })
            .style(Style::default().bg(t.surface)),
        columns[0],
    );
    render_confirmation_buttons(frame, columns[2], app, t, artifacts);
}

fn render_confirmation_buttons(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    t: &Theme,
    artifacts: &mut RenderArtifacts,
) {
    const LABELS: [&str; 3] = ["Allow", "Allow for chat", "Deny"];
    const BUTTON_HEIGHT: u16 = 3;
    const GAP: u16 = 1;
    let total_height = BUTTON_HEIGHT * LABELS.len() as u16 + GAP * 2;
    let start_y = area
        .y
        .saturating_add(area.height.saturating_sub(total_height) / 2);
    for (index, label) in LABELS.iter().enumerate() {
        let y = start_y + index as u16 * (BUTTON_HEIGHT + GAP);
        let rect = Rect::new(
            area.x,
            y,
            area.width,
            BUTTON_HEIGHT.min(area.bottom().saturating_sub(y)),
        );
        let focused = app.overlay_selection == index || hovered(app, rect);
        let color = if focused { t.accent } else { t.muted };
        frame.render_widget(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(color))
                .style(Style::default().bg(t.surface)),
            rect,
        );
        if rect.height > 1 {
            frame.render_widget(
                Paragraph::new(*label).alignment(Alignment::Center).style(
                    Style::default()
                        .fg(t.text)
                        .bg(t.surface)
                        .add_modifier(if focused {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Rect::new(
                    rect.x.saturating_add(1),
                    rect.y.saturating_add(rect.height / 2),
                    rect.width.saturating_sub(2),
                    1,
                ),
            );
        }
        artifacts.select_options.push((rect, index));
    }
}

fn render_workspace_path(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 76, 9);
    frame.render_widget(Clear, area);
    let block = popup_block("Choose Work workspace", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let path = app.workspace_path_input.iter().collect::<String>();
    frame.render_widget(
        Paragraph::new(path.as_str()).style(Style::default().fg(t.text).bg(t.surface_high)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    frame.set_cursor_position((
        inner.x
            + path
                .chars()
                .count()
                .min(inner.width.saturating_sub(1) as usize) as u16,
        inner.y,
    ));
}

fn selected_code_block(app: &App) -> Option<crate::app::CodeBlockAction> {
    app.code_blocks().get(app.code_block_selection).cloned()
}

fn render_code_actions(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 78, 22);
    frame.render_widget(Clear, area);
    let block = popup_block("Code block actions", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(code) = selected_code_block(app) else {
        frame.render_widget(Paragraph::new("Code block is no longer available"), inner);
        return;
    };
    let icons = Icons::from_config(&app.theme_config);
    let decorate = |icon: &str, label: &str| {
        if icon.is_empty() {
            label.to_owned()
        } else {
            format!("{icon} {label}")
        }
    };
    let mut actions = vec![
        decorate(icons.copy(), "Copy"),
        decorate(icons.save(), "Save as…"),
    ];
    if markdown::is_runnable_language(&code.language) {
        actions.push(decorate(icons.run(), "Run"));
    }
    let buttons = actions
        .iter()
        .enumerate()
        .map(|(index, action)| {
            if index == app.code_action_selection {
                format!("[ {action} ]")
            } else {
                format!("  {action}  ")
            }
        })
        .collect::<Vec<_>>()
        .join("  ");
    frame.render_widget(
        Paragraph::new(format!(
            "Block {} of {} · {} · message {}\n\n{}",
            app.code_block_selection + 1,
            app.code_blocks().len(),
            if code.language.is_empty() {
                "code"
            } else {
                &code.language
            },
            &code.message_id.to_string()[..8],
            code.code
        ))
        .wrap(Wrap { trim: false })
        .style(Style::default().fg(t.text).bg(t.surface_high)),
        Rect::new(
            inner.x,
            inner.y,
            inner.width,
            inner.height.saturating_sub(2),
        ),
    );
    frame.render_widget(
        Paragraph::new(buttons)
            .alignment(Alignment::Center)
            .style(Style::default().fg(t.accent)),
        Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 1),
    );
}

fn render_code_save_path(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 68, 7);
    frame.render_widget(Clear, area);
    let block = popup_block("Save code as…", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(format!(
            "Path: {}",
            app.code_save_path.iter().collect::<String>()
        ))
        .style(Style::default().fg(t.text)),
        inner,
    );
}

fn render_code_run_confirm(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 78, 22);
    frame.render_widget(Clear, area);
    let block = popup_block("Run shell code?", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let code = selected_code_block(app);
    let cwd = std::env::current_dir().unwrap_or_default();
    frame.render_widget(
        Paragraph::new(format!(
            "Working directory: {}\n\nCommands:\n{}\n\nEnter/Y run · N/Esc cancel",
            cwd.display(),
            code.as_ref().map_or("", |block| block.code.as_str())
        ))
        .wrap(Wrap { trim: false })
        .style(Style::default().fg(t.text)),
        inner,
    );
}

fn render_code_run_output(frame: &mut Frame, app: &App, t: &Theme) {
    let area = popup(frame, 82, 24);
    frame.render_widget(Clear, area);
    let block = popup_block("Command output", t);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(app.code_run_output.as_str())
            .wrap(Wrap { trim: false })
            .scroll((app.code_run_output_scroll, 0))
            .style(Style::default().fg(t.text)),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered_text(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn codex_expenses_show_conversation_total_in_header_and_provider_windows() {
        let mut app = App::default();
        app.chats[0].model = "codex/model".into();
        for percent in [1.0, 2.0] {
            app.push_stream_text("answer".into());
            app.finish_stream(
                crate::app::Usage {
                    codex: Some(crate::codex::QuotaUsage {
                        five_hour: Some(percent),
                        weekly: Some(percent / 2.0),
                    }),
                    ..Default::default()
                },
                None,
                String::new(),
            );
        }
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).unwrap();
        terminal
            .draw(|frame| {
                render_header(
                    frame,
                    Rect::new(0, 0, 160, 2),
                    &app,
                    &app.theme(),
                    false,
                    false,
                    &mut RenderArtifacts::default(),
                )
            })
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("5h ~3.0% · w ~1.5%"));
        assert!(!text.contains("Last"));
        assert!(!text.contains('$'));
        app.codex_limits = crate::codex::Limits::parse(
            &serde_json::json!({"primary":{"usedPercent":25,"windowDurationMins":300,"resetsAt":2000000000},"secondary":{"usedPercent":50,"windowDurationMins":10080,"resetsAt":2000600000}}),
        );
        app.overlay = Overlay::ApiKey;
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        terminal.draw(|frame| _ = render(frame, &app)).unwrap();
        assert!(rendered_text(&terminal).contains("Codex · 5h 25% · w 50%"));
    }

    #[test]
    fn chat_display_options_control_alignment_and_message_details() {
        let mut app = App::default();
        app.input = "A user message".chars().collect();
        app.submit();
        app.push_stream_text("An answer".into());
        app.finish_stream(
            crate::app::Usage {
                cost: 0.25,
                ..Default::default()
            },
            None,
            String::new(),
        );
        app.chats[app.active_chat].messages[1].response_time_ms = Some(1500);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        let draw = |terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>, app: &App| {
            terminal
                .draw(|frame| {
                    render_conversation_content(
                        frame,
                        Rect::new(0, 0, 80, 20),
                        app,
                        app.chat(),
                        true,
                        0,
                        &app.theme(),
                        &mut RenderArtifacts::default(),
                    )
                })
                .unwrap();
        };
        draw(&mut terminal, &app);
        let left = terminal.backend().buffer().content();
        let left_x = left
            .chunks(80)
            .find_map(|row| row.iter().position(|cell| cell.symbol() == "A"))
            .unwrap();
        assert!(!rendered_text(&terminal).contains("Response 1.5s"));

        app.theme_config.user_messages_right = true;
        app.theme_config.message_info = true;
        draw(&mut terminal, &app);
        let right = terminal.backend().buffer().content();
        let right_x = right
            .chunks(80)
            .find_map(|row| row.iter().position(|cell| cell.symbol() == "A"))
            .unwrap();
        assert!(right_x > left_x);
        assert!(rendered_text(&terminal).contains("Response 1.5s"));
        assert!(rendered_text(&terminal).contains("$0.25"));

        app.theme_config.show_message_costs = false;
        draw(&mut terminal, &app);
        assert!(rendered_text(&terminal).contains("Response 1.5s"));
        assert!(!rendered_text(&terminal).contains("$0.25"));
    }

    #[test]
    fn chat_header_places_preset_beside_title_and_hides_disabled_cost() {
        let mut app = App::default();
        app.chats[0].title = "Project".into();
        app.chats[0].preset_name = Some("Coding".into());
        app.chats[0].work_mode = true;
        app.chats[0].workspace_root = Some(std::path::PathBuf::from("/tmp/project"));
        app.push_stream_text("done".into());
        app.finish_stream(
            crate::app::Usage {
                cost: 0.25,
                ..Default::default()
            },
            None,
            String::new(),
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 2)).unwrap();
        let draw = |terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>, app: &App| {
            terminal
                .draw(|frame| {
                    render_header(
                        frame,
                        Rect::new(0, 0, 100, 2),
                        app,
                        &app.theme(),
                        false,
                        false,
                        &mut RenderArtifacts::default(),
                    )
                })
                .unwrap();
        };
        draw(&mut terminal, &app);
        let text = rendered_text(&terminal);
        assert!(text.contains("Project  ·  Coding"));
        assert!(text.contains("/tmp/project  ·  $0.25"));
        app.theme_config.show_message_costs = false;
        draw(&mut terminal, &app);
        let text = rendered_text(&terminal);
        assert!(text.contains("/tmp/project"));
        assert!(!text.contains("$0.25"));
    }

    #[test]
    fn active_chat_shows_model_reasoning_and_search_above_composer() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.chats[0].model = "openai/gpt-5.6-luna".into();
        app.input = "Hello".chars().collect();
        app.submit();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let composer = artifacts.composer_rect.unwrap();
        assert_eq!(artifacts.composer_model.unwrap().y + 1, composer.y);
        assert_eq!(artifacts.composer_reasoning.unwrap().y + 1, composer.y);
        assert_eq!(artifacts.composer_search.unwrap().y + 1, composer.y);
        let text = rendered_text(&terminal);
        assert!(text.contains("gpt 5.6 luna"));
        assert!(text.contains("Search"));
        assert!(!text.contains("Message RECA"));
        assert!(!text.contains("Esc to interrupt"));
        let model = artifacts.composer_model.unwrap();
        let reasoning = artifacts.composer_reasoning.unwrap();
        let search = artifacts.composer_search.unwrap();
        assert_eq!(reasoning.x, model.right() + 3);
        assert_eq!(search.x, reasoning.right() + 3);
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((model.right() + 1, model.y))
                .unwrap()
                .symbol(),
            "│"
        );
    }

    #[test]
    fn user_message_rows_are_selectable_in_both_chat_alignments() {
        let mut app = App::default();
        app.input = "Select this message".chars().collect();
        app.submit();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| {
                render_conversation_content(
                    frame,
                    Rect::new(0, 0, 80, 20),
                    &app,
                    app.chat(),
                    true,
                    0,
                    &app.theme(),
                    &mut artifacts,
                )
            })
            .unwrap();
        let left = artifacts
            .conversation_text_rows
            .iter()
            .find(|row| row.text.contains("Select this message"))
            .unwrap();
        assert_eq!(left.message_index, 0);
        let left_x = left.rect.x;
        app.theme_config.user_messages_right = true;
        artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| {
                render_conversation_content(
                    frame,
                    Rect::new(0, 0, 80, 20),
                    &app,
                    app.chat(),
                    true,
                    0,
                    &app.theme(),
                    &mut artifacts,
                )
            })
            .unwrap();
        let right = artifacts
            .conversation_text_rows
            .iter()
            .find(|row| row.text.contains("Select this message"))
            .unwrap();
        assert!(right.rect.x > left_x);
        assert_eq!(right.rect.width as usize, right.text.width());
    }

    #[test]
    fn select_uses_all_available_rows_and_sits_to_right_of_parent() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.appearance_draft = app.theme_config.clone();
        app.open_select(crate::app::SelectKind::CostCurrency, Overlay::Appearance, 3);
        let backend = ratatui::backend::TestBackend::new(120, 40);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert_eq!(
            artifacts
                .select_options
                .iter()
                .map(|(_, index)| *index)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        let parent_x = (120 - 58) / 2;
        assert!(
            artifacts
                .select_options
                .iter()
                .all(|(rect, _)| rect.x > parent_x + 58)
        );
    }

    #[test]
    fn composer_reasoning_options_follow_the_anchored_popup() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.reasoning_models.insert(app.chat().model.clone());
        app.open_select(crate::app::SelectKind::ReasoningLevel, Overlay::None, 0);
        let backend = ratatui::backend::TestBackend::new(120, 40);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let options = artifacts
            .select_options
            .iter()
            .map(|(rect, _)| *rect)
            .collect::<Vec<_>>();
        let anchor = artifacts.composer_reasoning.unwrap();
        assert!(!options.is_empty());
        assert!(options[0].y < anchor.y);
    }

    #[test]
    fn provider_page_shows_converted_credits_after_opening() {
        let mut app = App::default();
        app.overlay = Overlay::Settings;
        app.provider_hint = "••••1234 · local".into();
        app.openrouter_credits_usd = Some(12.34);
        app.theme_config.cost_currency = crate::theme::CostCurrency::Huf;
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| _ = render(frame, &app)).unwrap();
        let closed = rendered_text(&terminal);
        assert!(!closed.contains("4096.88 Ft"));
        assert!(!closed.contains("Theme, layout, and display options"));
        assert!(!closed.contains("Enter open"));
        assert!(!closed.contains("Esc close"));
        app.overlay = Overlay::ApiKey;
        terminal.draw(|frame| _ = render(frame, &app)).unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("••••1234 · 4096.88 Ft remaining"));
        assert!(!text.contains("Remaining credits"));
        assert!(!text.contains("· local"));
        assert!(!text.contains("Changelog"));
        assert!(text.contains("1.0.0"));
    }

    #[test]
    fn settings_start_compact_and_show_real_page_after_opening() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.overlay = Overlay::Settings;
        app.overlay_selection = 2;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 34)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let compact_x = artifacts.settings_nav_regions[2].0.x;
        assert!(compact_x > 30);
        assert!(!rendered_text(&terminal).contains("Theme, layout, and display options"));

        app.overlay = Overlay::Appearance;
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert!(artifacts.settings_nav_regions[2].0.x < compact_x);
        assert!(rendered_text(&terminal).contains("Theme"));
    }

    #[test]
    fn settings_page_slides_out_from_compact_list() {
        let mut app = App::default();
        app.overlay = Overlay::Appearance;
        app.animations.previous_settings_page = Some(Overlay::Settings);
        app.animations.settings_page = crate::animation::Animation::new(
            0.0,
            1.0,
            std::time::Duration::from_secs(10),
            crate::animation::Easing::EaseInOut,
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 34)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let initial_x = artifacts.settings_nav_regions[2].0.x;
        assert!(initial_x > 30);
        app.animations.settings_page = crate::animation::Animation::immediate(1.0);
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert!(artifacts.settings_nav_regions[2].0.x < initial_x);
    }

    #[test]
    fn settings_navigation_follows_conversation_side_and_preferences_contain_subpages() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.theme_config.theme = crate::theme::ThemeMode::RecaDark;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 34)).unwrap();
        for (layout, nav_on_right) in [
            (ConversationLayout::Left, false),
            (ConversationLayout::Top, false),
            (ConversationLayout::Right, true),
        ] {
            app.theme_config.conversation_layout = layout;
            app.overlay = Overlay::Preferences;
            let mut artifacts = RenderArtifacts::default();
            terminal
                .draw(|frame| artifacts = render(frame, &app))
                .unwrap();
            assert_eq!(artifacts.settings_nav_regions.len(), 6);
            assert_eq!(artifacts.settings_nav_regions[0].0.x > 55, nav_on_right);
            let active = artifacts.settings_nav_regions[3].0;
            let seam = if nav_on_right {
                active.x - 3
            } else {
                active.right() + 2
            };
            assert_eq!(
                terminal
                    .backend()
                    .buffer()
                    .cell((seam, active.y + 1))
                    .unwrap()
                    .symbol(),
                " "
            );
            assert_eq!(
                terminal
                    .backend()
                    .buffer()
                    .cell((seam, active.y))
                    .unwrap()
                    .symbol(),
                if nav_on_right { "╰" } else { "╯" }
            );
            assert_eq!(
                terminal
                    .backend()
                    .buffer()
                    .cell((seam, active.bottom() - 1))
                    .unwrap()
                    .symbol(),
                if nav_on_right { "╭" } else { "╮" }
            );
            assert_eq!(
                terminal
                    .backend()
                    .buffer()
                    .cell((if nav_on_right { seam + 1 } else { seam - 1 }, active.y))
                    .unwrap()
                    .symbol(),
                "─"
            );
            let near = terminal
                .backend()
                .buffer()
                .cell((seam, active.y - 1))
                .unwrap()
                .fg;
            let far = terminal
                .backend()
                .buffer()
                .cell((seam, active.y - 6))
                .unwrap()
                .fg;
            assert_ne!(near, app.theme().accent);
            assert_ne!(near, app.theme().surface_high);
            assert_eq!(far, app.theme().surface_high);
            assert!(if nav_on_right {
                seam + 1 < active.x
            } else {
                active.right() < seam
            });
            let text = rendered_text(&terminal);
            assert!(text.contains("Search"));
            assert!(text.contains("Recall"));
            assert!(text.contains("Keybinds"));
            assert!(!text.contains("Changelog"));
            app.overlay = Overlay::Memories;
            terminal.draw(|frame| _ = render(frame, &app)).unwrap();
        }
    }

    #[test]
    fn idea_drawer_renders_titles_without_exposing_prompts() {
        let mut app = App::default();
        app.chats[0].idea_suggestions = vec![crate::app::IdeaSuggestion {
            title: "🧠 Revisit recall".into(),
            prompt: "Review the complete recall design and identify the next decision.".into(),
        }];
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| _ = render(frame, &app)).unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("Revisit recall"), "{text}");
        assert!(!text.contains("Review the complete recall design"));
    }

    #[test]
    fn empty_chat_uses_centered_composer_and_hides_cost_until_first_message() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.chats[0].model = "openai/gpt-5.6-luna".into();
        app.chats[0].idea_suggestions = [
            "Explore a topic with a complete title",
            "Draft a plan",
            "Review a decision",
        ]
        .into_iter()
        .map(|title| crate::app::IdeaSuggestion {
            title: title.into(),
            prompt: "Tell me about this topic".into(),
        })
        .collect();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let empty = rendered_text(&terminal);
        let centered = artifacts.composer_rect.unwrap();
        assert!(empty.contains("New chat"));
        assert!(empty.contains("gpt 5.6 luna"));
        assert!(!empty.contains("openai/"));
        assert!(!empty.contains("Conversation $"));
        assert!(empty.contains("Ideas:"));
        assert_eq!(artifacts.idea_regions.len(), 3);
        assert!(empty.contains("Explore a topic with a complete title"));
        assert!(artifacts.idea_regions[0].0.y > centered.bottom());
        assert_eq!(artifacts.idea_regions[0].0.y, centered.bottom() + 2);
        assert!(
            artifacts
                .idea_regions
                .windows(2)
                .all(|pair| pair[1].0.y == pair[0].0.y + 1)
        );
        assert!(
            artifacts
                .idea_regions
                .iter()
                .all(|(rect, _)| rect.width == centered.width && rect.bottom() <= 29)
        );
        assert!(artifacts.composer_model.is_some());
        let title_y = 1 + 28 * 32 / 100;
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer.cell((3, title_y)).unwrap().symbol(), " ");
        assert_eq!(buffer.cell((96, title_y)).unwrap().symbol(), " ");
        assert!(centered.y < 20 + centered.height);
        assert!(centered.bottom() < 29);

        app.input = "Hello".chars().collect();
        app.cursor = app.input.len();
        app.submit();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let sent = rendered_text(&terminal);
        assert!(!sent.contains("$"));
        assert!(artifacts.composer_rect.unwrap().y > centered.y);
        assert!(artifacts.composer_rect.unwrap().width > centered.width);
        assert_eq!(artifacts.composer_rect.unwrap().bottom(), 30);
        app.push_stream_text("Hi".into());
        app.finish_stream(
            crate::app::Usage {
                cost: 0.01,
                ..Default::default()
            },
            None,
            String::new(),
        );
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert!(rendered_text(&terminal).contains("$0.01"));
    }

    #[test]
    fn composer_dock_interpolates_from_center_to_bottom() {
        let area = Rect::new(3, 1, 94, 28);
        let from = landing_composer_rect(area, 3);
        let to = Rect::new(3, 25, 94, 3);
        assert_eq!(interpolate_rect(from, to, 0.0), from);
        assert_eq!(interpolate_rect(from, to, 1.0), to);
        let midway = interpolate_rect(from, to, 0.5);
        assert!(midway.y > from.y && midway.y < to.y);
        assert!(midway.width > from.width && midway.width < to.width);
    }

    #[test]
    fn toast_layout_handles_ascii_and_each_icon_style() {
        let area = Rect::new(0, 0, 100, 30);
        let none = calculate_toast_layout(
            area,
            "Saved",
            Icons::for_style(crate::theme::IconStyle::None),
        )
        .unwrap();
        let unicode = calculate_toast_layout(
            area,
            "Saved",
            Icons::for_style(crate::theme::IconStyle::Unicode),
        )
        .unwrap();
        let nerd = calculate_toast_layout(
            area,
            "Saved",
            Icons::for_style(crate::theme::IconStyle::NerdFont),
        )
        .unwrap();
        assert_eq!(none.lines.len(), 1);
        assert_eq!(none.rect.height, 3);
        assert_eq!(none.lines[0], "Saved");
        assert_eq!(none.heading, "OK");
        assert!(unicode.heading.starts_with("✓ OK"));
        assert!(nerd.heading.contains("OK"));
        assert!(none.rect.width < unicode.rect.width);
        assert!(unicode.rect.right() <= area.right() && nerd.rect.right() <= area.right());
    }

    #[test]
    fn toast_layout_wraps_long_messages_and_handles_narrow_resize() {
        let message = "A recoverable warning with enough descriptive text to wrap cleanly without silently losing the useful details";
        let wide = calculate_toast_layout(
            Rect::new(0, 0, 80, 20),
            message,
            Icons::for_style(crate::theme::IconStyle::Unicode),
        )
        .unwrap();
        let narrow_area = Rect::new(0, 0, 22, 12);
        let narrow = calculate_toast_layout(
            narrow_area,
            message,
            Icons::for_style(crate::theme::IconStyle::Unicode),
        )
        .unwrap();
        assert!(wide.lines.len() > 1);
        assert!(narrow.lines.len() > wide.lines.len());
        assert!(
            narrow
                .lines
                .iter()
                .all(|line| line.width() <= narrow.rect.width.saturating_sub(4) as usize)
        );
        assert!(narrow.rect.right() <= narrow_area.right());
        assert!(narrow.rect.bottom() <= narrow_area.bottom());
        assert_ne!(wide.rect, narrow.rect);
    }

    #[test]
    fn quick_model_picker_opens_above_the_composer_model() {
        use std::time::Duration;
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut app = App::default();
        app.model_picker_target = crate::app::ModelPickerTarget::QuickChat;
        app.animations.model_picker = crate::animation::Animation::new(
            0.0,
            1.0,
            Duration::from_secs(1),
            crate::animation::Easing::EaseOut,
        );
        let mut opening = Rect::default();
        terminal
            .draw(|frame| {
                ACTIVE_MAIN_RECT.with(|rect| rect.set(Some(Rect::new(3, 1, 94, 28))));
                COMPOSER_MODEL_RECT.with(|rect| rect.set(Some(Rect::new(10, 25, 12, 1))));
                opening = quick_model_picker_area(frame, &app);
            })
            .unwrap();
        assert_eq!(opening.x, 10);
        assert_eq!(opening.bottom(), 25);
        assert!(opening.height < 20);

        app.animations.model_picker = crate::animation::Animation::immediate(1.0);
        terminal
            .draw(|frame| opening = quick_model_picker_area(frame, &app))
            .unwrap();
        assert_eq!(opening.height, 20);
        assert_eq!(opening.y, 5);
    }

    #[test]
    fn model_picker_rows_show_name_and_price_without_capability_labels() {
        let mut app = App::default();
        let model = "openai/gpt-5.5".to_owned();
        app.models = vec![model.clone()];
        app.tool_models.insert(model.clone());
        app.vision_models.insert(model.clone());
        app.reasoning_models.insert(model.clone());
        app.model_prices_per_million.insert(model, 17.5);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|frame| render_models(frame, &app, &app.theme()))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("gpt 5.5"));
        assert!(text.contains("$17.50/M avg"));
        assert!(!text.contains("vision"));
        assert!(!text.contains("reasoning"));
        assert!(!text.contains("tools"));
    }

    #[test]
    fn model_picker_shows_only_the_final_model_name_segment() {
        assert_eq!(
            short_model_name("anthropic/claude-sonnet-4"),
            "claude-sonnet-4"
        );
        assert_eq!(short_model_name("provider/team/model"), "model");
        assert_eq!(short_model_name("standalone"), "standalone");
        assert_eq!(friendly_model_name("openai/gpt-5.6-luna"), "gpt 5.6 luna");
    }

    #[test]
    fn truncated_conversation_titles_end_in_ellipsis() {
        assert_eq!(ellipsize("A long conversation title", 10), "A long ...");
        assert_eq!(ellipsize("Short", 10), "Short");
    }
    use ratatui::{Terminal, backend::TestBackend};
    #[test]
    fn explicit_newlines_grow_composer() {
        let input: Vec<char> = "one\ntwo\nthree".chars().collect();
        assert_eq!(visual_line_count(&input, 40), 3);
    }
    #[test]
    fn wraps_visual_lines() {
        let input: Vec<char> = "123456789".chars().collect();
        assert_eq!(visual_line_count(&input, 4), 3);
    }
    #[test]
    fn composer_inserts_a_visual_newline_at_exact_width() {
        let input: Vec<char> = "1234".chars().collect();
        assert_eq!(soft_wrap_input(&input, 4), "1234\n");
        let overflow: Vec<char> = "12345".chars().collect();
        assert_eq!(soft_wrap_input(&overflow, 4), "1234\n5");
    }
    #[test]
    fn composer_moves_a_whole_word_to_the_next_line() {
        let input: Vec<char> = "hello world".chars().collect();
        assert_eq!(soft_wrap_input(&input, 8), "hello \nworld");
        assert_eq!(visual_cursor(&input, input.len(), 8), (1, 5));
    }
    #[test]
    fn wrapped_reasoning_keeps_its_vertical_rule() {
        let theme = App::default().theme();
        let lines = render_reasoning("reasoning text that must wrap", 10, &theme);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| line.to_string().starts_with("│ ")));
    }
    #[test]
    fn formats_actual_dollar_costs() {
        assert_eq!(dollars(0.0012345), "$0.001234");
        assert_eq!(dollars(1.25), "$1.2500");
        assert_eq!(money(1.0, crate::theme::CostCurrency::Eur), "€0.860000");
        assert_eq!(money(1.0, crate::theme::CostCurrency::Huf), "332.00 Ft");
    }
    #[test]
    fn activity_indicator_respects_animation_preference() {
        let mut app = App::default();
        app.pending_since = Some(std::time::Instant::now());
        app.agent_activity = Some("Searching…".into());
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        assert_eq!(activity_label(&app), "Searching…");
        app.theme_config.animations = crate::theme::AnimationLevel::Full;
        assert!(activity_label(&app).starts_with("Searching "));
        app.theme_config.animations = crate::theme::AnimationLevel::Reduced;
        assert!(activity_label(&app).starts_with("Searching."));
    }
    #[test]
    fn media_generation_indicator_uses_the_thinking_gradient_diagonally() {
        assert_eq!(sliding_gradient_strength(9.0, 9.0), 1.0);
        assert_eq!(
            sliding_gradient_strength(5.0 + 2.0 * 2.0, 9.0),
            sliding_gradient_strength(7.0 + 1.0 * 2.0, 9.0)
        );
        assert_eq!(sliding_gradient_strength(20.0, 9.0), 0.0);

        let mut app = App::default();
        let theme = app.theme();
        app.media_generations.insert(
            "audio".into(),
            std::time::Instant::now() - std::time::Duration::from_secs_f32(1.96),
        );
        app.theme_config.animations = crate::theme::AnimationLevel::Full;
        let animated = media_generation_indicator_lines(&app, &theme, 44);
        assert_eq!(animated.len(), 8);
        assert!(animated[0].to_string().contains('╭'));
        assert!(animated[7].to_string().contains('╰'));
        let interior = animated[1..7]
            .iter()
            .flat_map(|line| line.spans.iter().skip(2).take(line.spans.len() - 3))
            .collect::<Vec<_>>();
        assert!(interior.iter().all(|span| span.content.as_ref() == " "));
        assert!(
            interior
                .iter()
                .any(|span| span.style.bg != Some(theme.surface_high))
        );

        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        let still = media_generation_indicator_lines(&app, &theme, 44);
        assert!(
            still[1..7]
                .iter()
                .flat_map(|line| line.spans.iter().skip(2).take(line.spans.len() - 3))
                .all(|span| span.style.bg == Some(theme.surface_high))
        );
    }
    #[test]
    fn work_duration_uses_compact_seconds_and_minutes() {
        assert_eq!(format_work_duration(1), "1s");
        assert_eq!(format_work_duration(42_000), "42s");
        assert_eq!(format_work_duration(102_000), "1m 42s");
    }
    #[test]
    fn work_mode_card_keeps_continuous_edges_and_uses_a_compact_unfilled_button() {
        let app = App::default();
        let theme = app.theme();
        let mut lines = Vec::new();
        let mut buttons = Vec::new();
        append_work_mode_proposal(
            &mut lines,
            100,
            "/home/cranky/Development/example",
            &theme,
            &mut buttons,
        );
        assert_eq!(lines.len(), 7);
        assert!(
            lines[1]
                .to_string()
                .contains("Switch to Work Mode for: /home/cranky/Development/example")
        );
        assert!(lines[3].to_string().starts_with("  │"));
        assert!(lines[3].to_string().ends_with('│'));
        assert_eq!(buttons[0].2, 14);

        let hovered = work_mode_button_lines(14, "Switch", true, &theme);
        assert!(
            hovered
                .iter()
                .flat_map(|line| line.spans.iter())
                .all(|span| span.style.bg.is_none())
        );
        assert_eq!(hovered[0].style.fg, Some(theme.accent));
        assert_eq!(hovered[1].spans[0].style.fg, Some(theme.accent));
        assert_eq!(hovered[1].spans[1].style.fg, Some(theme.text));
    }
    fn image_attachment(width: u32, height: u32) -> crate::app::Attachment {
        crate::app::Attachment {
            id: uuid::Uuid::new_v4(),
            path: "image.png".into(),
            name: "image.png".into(),
            mime_type: "image/png".into(),
            kind: crate::app::AttachmentKind::Image,
            size: 1,
            width: Some(width),
            height: Some(height),
            duration_seconds: None,
            generation: None,
        }
    }
    #[test]
    fn audio_attachment_box_shows_name_controls_and_progress() {
        let app = App::default();
        let attachment = crate::app::Attachment {
            id: uuid::Uuid::new_v4(),
            path: "tone.wav".into(),
            name: "tone.wav".into(),
            mime_type: "audio/wav".into(),
            kind: crate::app::AttachmentKind::Audio,
            size: 1_024,
            width: None,
            height: None,
            duration_seconds: Some(2.0),
            generation: None,
        };
        let theme = app.theme();
        let rendered = audio_attachment_lines(&attachment, &app, &theme, 80)
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("tone.wav"));
        assert!(rendered.contains("▶"));
        assert!(rendered.contains("0:00/0:02"));
        assert_eq!(rendered.lines().count(), 2);
        assert_eq!(audio_progress(0.0, Some(2.0), 16), (0, false));
        assert_eq!(audio_progress(1.99, Some(2.0), 16), (15, false));
        assert_eq!(audio_progress(2.0, Some(2.0), 16), (16, true));
    }
    #[test]
    fn image_cells_cover_portrait_landscape_tiny_and_large_images() {
        assert_eq!(
            image_cell_size(&image_attachment(1, 1), 10, 4, CellSize::default()),
            (8, 4)
        );
        let landscape = image_cell_size(&image_attachment(4000, 1000), 40, 12, CellSize::default());
        assert_eq!(landscape, (40, 5));
        let portrait = image_cell_size(&image_attachment(1000, 4000), 40, 12, CellSize::default());
        assert_eq!(portrait, (6, 12));
        let huge = image_cell_size(
            &image_attachment(u32::MAX, u32::MAX),
            50,
            10,
            CellSize::default(),
        );
        assert!(huge.0 <= 50 && huge.1 <= 10);
    }

    #[test]
    fn generated_image_attachment_shows_model_and_cost_metadata() {
        let app = App::default();
        let theme = app.theme();
        let mut attachment = image_attachment(1024, 1024);
        attachment.generation = Some(crate::app::MediaGenerationMetadata {
            model: "example/image-model".into(),
            cost_usd: Some(0.04),
        });
        let line = attachment_line(
            &attachment,
            &theme,
            Icons::from_config(&app.theme_config),
            crate::theme::CostCurrency::Usd,
        )
        .to_string();
        assert!(line.contains("generated · example/image-model"));
        assert!(line.contains("$0.040000"));
    }
    #[test]
    fn image_layout_uses_physical_cells_and_handles_empty_space() {
        let cells = CellSize {
            width: 10.0,
            height: 24.0,
        };
        assert_eq!(
            image_cell_size(&image_attachment(100, 100), 50, 10, cells),
            (24, 10)
        );
        assert_eq!(
            image_cell_size(&image_attachment(1600, 900), 10, 2, cells),
            (9, 2)
        );
        assert_eq!(
            image_cell_size(&image_attachment(100, 100), 0, 2, cells),
            (0, 0)
        );
        assert_eq!(
            image_cell_size(&image_attachment(100, 100), 10, 0, cells),
            (0, 0)
        );
    }

    #[test]
    fn composer_reserves_rows_for_multiple_thumbnails() {
        let app = App {
            pending_attachments: vec![
                image_attachment(1600, 900),
                image_attachment(900, 1600),
                image_attachment(32, 32),
            ],
            ..App::default()
        };
        assert_eq!(pending_attachment_rows(&app), 6);
        assert!(composer_height(&app, 100) >= 9);
    }
    #[test]
    fn scrolled_images_are_placed_only_when_fully_inside_viewport() {
        let viewport = Rect::new(2, 3, 60, 10);
        assert_eq!(
            scrolled_image_rect(viewport, 12, 20, 4, 10),
            Some(Rect::new(4, 5, 20, 4))
        );
        assert!(scrolled_image_rect(viewport, 8, 20, 4, 10).is_none());
        assert!(scrolled_image_rect(viewport, 18, 20, 4, 10).is_none());
    }

    fn image_message(body: &str, attachment: crate::app::Attachment) -> crate::app::Message {
        crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: Role::User,
            body: body.into(),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![attachment],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        }
    }

    fn frame_placements(app: &App, width: u16, height: u16) -> Vec<ImagePlacement> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut placements = Vec::new();
        terminal
            .draw(|frame| placements = render(frame, app).image_placements)
            .unwrap();
        placements
    }

    #[test]
    fn image_moves_by_exact_scroll_delta_and_keeps_its_size() {
        let attachment = image_attachment(1600, 900);
        let attachment_id = attachment.id;
        let mut app = App::default();
        app.chats[0]
            .messages
            .push(image_message("message body", attachment));
        app.chats[0].messages.push(image_message(
            &"following text\n".repeat(12),
            crate::app::Attachment {
                kind: crate::app::AttachmentKind::Text,
                ..image_attachment(1, 1)
            },
        ));

        let mut samples = Vec::new();
        for scroll in 0..30 {
            app.scroll = scroll;
            if let Some(placement) = frame_placements(&app, 100, 36)
                .into_iter()
                .find(|placement| placement.attachment.id == attachment_id)
            {
                samples.push((scroll, placement.rect));
            }
        }
        let ((first_scroll, first), (second_scroll, second)) = samples
            .windows(2)
            .find_map(|pair| (pair[1].0 == pair[0].0 + 1).then_some((pair[0], pair[1])))
            .expect("image should be visible across adjacent scroll positions");
        assert_eq!(second_scroll, first_scroll + 1);
        assert_eq!(second.y, first.y + 1);
        assert_eq!((second.width, second.height), (first.width, first.height));
    }

    #[test]
    fn overlays_and_chat_switches_suppress_stale_placements() {
        let mut app = App::default();
        app.chats[0]
            .messages
            .push(image_message("visible", image_attachment(900, 1600)));
        assert_eq!(frame_placements(&app, 100, 36).len(), 1);

        app.overlay = Overlay::Settings;
        assert!(frame_placements(&app, 100, 36).is_empty());
        app.overlay = Overlay::None;
        app.new_chat();
        assert!(frame_placements(&app, 100, 36).is_empty());
    }

    #[test]
    fn resizing_rebuilds_bounded_rectangles_from_the_current_viewport() {
        let mut app = App::default();
        app.chats[0]
            .messages
            .push(image_message("visible", image_attachment(4000, 1000)));
        let wide = frame_placements(&app, 120, 40).remove(0);
        let narrow = frame_placements(&app, 55, 30).remove(0);
        assert!(wide.rect.width >= narrow.rect.width);
        assert!(wide.viewport.contains(wide.rect.as_position()));
        assert!(narrow.viewport.contains(narrow.rect.as_position()));
        assert!(wide.rect.bottom() <= wide.viewport.bottom());
        assert!(narrow.rect.bottom() <= narrow.viewport.bottom());
    }

    #[test]
    fn conversation_layout_supports_top_strip_and_collapses_on_narrow_terminals() {
        let area = Rect::new(0, 0, 120, 40);
        let top = calculate_screen_layout(area, &crate::theme::ThemeConfig::default(), 0.0);
        assert_eq!(top.main, Rect::new(3, 1, 114, 38));
        assert!(top.sidebar.is_none());
        let top_open = calculate_screen_layout(area, &crate::theme::ThemeConfig::default(), 1.0);
        assert_eq!(top_open.sidebar.unwrap(), Rect::new(3, 1, 114, 8));
        assert_eq!(top_open.main, Rect::new(3, 9, 114, 30));
        let narrow_top = calculate_screen_layout(
            Rect::new(0, 0, 93, 30),
            &crate::theme::ThemeConfig::default(),
            1.0,
        );
        assert!(narrow_top.sidebar.is_some());
        let mut config = crate::theme::ThemeConfig::default();
        config.conversation_layout = ConversationLayout::Left;
        config.sidebar_width = 30;
        let left = calculate_screen_layout(area, &config, 1.0);
        assert_eq!(left.sidebar.unwrap().width, 30);
        assert!(left.main.x > left.sidebar.unwrap().x);
        let narrow = calculate_screen_layout(Rect::new(0, 0, 80, 30), &config, 1.0);
        assert!(narrow.sidebar.is_none());
        assert_eq!(narrow.main, Rect::new(3, 1, 74, 28));
    }

    #[test]
    fn conversation_sidebar_groups_chats_and_uses_requested_markers() {
        let mut app = App::default();
        app.chats[0].title = "Recent chat".into();
        app.new_chat();
        app.chats[0].title = "Older work".into();
        app.chats[0].work_mode = true;
        app.chats[0].last_activity_at =
            Some((chrono::Utc::now() - chrono::Duration::days(4)).to_rfc3339());
        let older_id = app.chats[0].id;
        app.chat_runtime
            .entry(older_id)
            .or_default()
            .completed_while_away = true;
        assert_eq!(
            conversation_marker(&app, 0, Icons::from_config(&app.theme_config)),
            "\u{f0fc4} "
        );
        assert_eq!(
            conversation_marker(&app, 1, Icons::from_config(&app.theme_config)),
            "  "
        );
        app.chat_runtime
            .get_mut(&older_id)
            .unwrap()
            .completed_while_away = false;
        assert_eq!(
            conversation_marker(&app, 0, Icons::from_config(&app.theme_config)),
            "\u{e3e3} "
        );
        app.pending_since = Some(std::time::Instant::now());
        assert!(
            !conversation_marker(&app, 0, Icons::from_config(&app.theme_config))
                .contains("\u{e3e3}")
        );
        app.pending_since = None;

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(32, 30)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        app.theme_config.conversation_layout = ConversationLayout::Left;
        terminal
            .draw(|frame| {
                render_sidebar(
                    frame,
                    Rect::new(0, 0, 32, 30),
                    &app,
                    &app.theme(),
                    &mut artifacts,
                )
            })
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("Recents"));
        assert!(text.contains("Older"));
        assert!(text.contains("Recent chat"));
        assert!(text.contains("Older work"));
        assert!(artifacts.sidebar_new_chat.unwrap().y < artifacts.sidebar_search.unwrap().y);
        assert!(artifacts.sidebar_search.unwrap().y < artifacts.conversation_regions[0].0.y);
        assert!(artifacts.sidebar_settings.unwrap().y > artifacts.conversation_regions[1].0.y);
    }

    #[test]
    fn top_conversation_layout_renders_clickable_tabs() {
        let mut app = App::default();
        app.chats[0].title = "First chat".into();
        app.new_chat();
        app.chats[0].title = "Second chat".into();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 8)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| {
                render_sidebar(
                    frame,
                    Rect::new(0, 0, 100, 8),
                    &app,
                    &app.theme(),
                    &mut artifacts,
                )
            })
            .unwrap();
        assert!(rendered_text(&terminal).contains("Recents"));
        assert_eq!(artifacts.conversation_regions.len(), 2);
        assert_eq!(artifacts.conversation_regions[0].0.y, 3);
        assert_eq!(artifacts.conversation_regions[1].0.y, 3);
        assert_eq!(artifacts.sidebar_settings.unwrap().y, 6);
    }

    #[test]
    fn left_and_right_layouts_are_exact_mirrors() {
        let area = Rect::new(0, 0, 120, 40);
        let mut config = crate::theme::ThemeConfig::default();
        config.sidebar_width = 30;
        config.conversation_layout = ConversationLayout::Left;
        let left = calculate_screen_layout(area, &config, 1.0);
        config.conversation_layout = ConversationLayout::Right;
        let right = calculate_screen_layout(area, &config, 1.0);
        assert_eq!(left.main.width, right.main.width);
        assert_eq!(left.sidebar.unwrap().width, right.sidebar.unwrap().width);
        assert_eq!(left.sidebar.unwrap().x, 1);
        assert_eq!(right.sidebar.unwrap().right(), 119);
    }

    #[test]
    fn work_activity_sits_opposite_the_conversation_sidebar() {
        let area = Rect::new(3, 1, 114, 38);
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.theme_config.conversation_layout = ConversationLayout::Left;
        let (conversation, activity) = calculate_work_activity_layout(area, &app);
        let activity = activity.unwrap();
        assert_eq!(conversation.right() + 1, activity.x);

        app.theme_config.conversation_layout = ConversationLayout::Right;
        let (conversation, activity) = calculate_work_activity_layout(area, &app);
        let activity = activity.unwrap();
        assert_eq!(activity.right() + 1, conversation.x);

        app.theme_config.work_activity_panel = false;
        assert!(calculate_work_activity_layout(area, &app).1.is_none());
        app.theme_config.work_activity_panel = true;
        assert!(
            calculate_work_activity_layout(Rect::new(0, 0, 80, 30), &app)
                .1
                .is_none()
        );
    }

    #[test]
    fn animated_sidebars_never_overlap_the_conversation_pane() {
        let area = Rect::new(0, 0, 120, 40);
        for layout in [ConversationLayout::Left, ConversationLayout::Right] {
            let config = crate::theme::ThemeConfig {
                conversation_layout: layout,
                sidebar_width: 30,
                ..Default::default()
            };
            for progress in [0.1, 0.5, 0.9] {
                let screen = calculate_screen_layout(area, &config, progress);
                assert!(!screen.sidebar.unwrap().intersects(screen.main));
            }
        }
    }
    #[test]
    fn web_result_view_is_readable_clickable_and_resize_safe() {
        let activity = crate::app::WorkToolActivity {
            id: "research-1".into(),
            name: "web_search".into(),
            label: "Search".into(),
            arguments: serde_json::json!({"query":"Rust"}),
            result: Some(
                serde_json::json!({"results":[{"title":"Official Rust","url":"https://rust-lang.org/","snippet":"Readable research excerpt"}]}),
            ),
            detail: String::new(),
            status: crate::app::WorkToolStatus::Success,
            elapsed_ms: 0,
        };
        for (width, height) in [(80, 20), (30, 8), (12, 3)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            let app = App::default();
            let mut artifacts = RenderArtifacts::default();
            terminal
                .draw(|frame| {
                    render_web_result(
                        frame,
                        frame.area(),
                        &activity,
                        0,
                        &app.theme(),
                        &mut artifacts,
                    );
                })
                .unwrap();
            let text = rendered_text(&terminal);
            assert!(!text.contains("\"results\""));
            if height <= 3 {
                assert!(artifacts.web_source_regions.is_empty());
                continue;
            }
            assert_eq!(artifacts.web_source_regions.len(), 1);
            let (rect, url) = &artifacts.web_source_regions[0];
            assert!(rect.right() <= width && rect.bottom() <= height);
            assert_eq!(url, "https://rust-lang.org/");
        }
    }
    #[test]
    fn search_key_edit_never_renders_the_secret() {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
        let app = App {
            overlay: Overlay::SearchSettings,
            search_editing: true,
            search_field: 1,
            secret_input: "never-show-this-key".chars().collect(),
            ..Default::default()
        };
        terminal
            .draw(|frame| {
                let _ = render(frame, &app);
            })
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(!text.contains("never-show"));
        assert!(text.contains('•'));
    }

    #[test]
    fn sidebar_ellipsis_uses_terminal_columns() {
        assert_eq!(ellipsize_display("界界界界", 7), "界界...");
        assert_eq!(ellipsize_display("abcdef", 3), "...");
    }

    #[test]
    fn left_and_right_sidebar_images_stay_inside_main_pane() {
        for layout in [ConversationLayout::Left, ConversationLayout::Right] {
            let mut app = App::default();
            app.theme_config.conversation_layout = layout;
            app.theme_config.sidebar_width = 28;
            app.animations.sidebar = crate::animation::Animation::immediate(1.0);
            app.chats[0]
                .messages
                .push(image_message("visible", image_attachment(1600, 900)));
            let placement = frame_placements(&app, 120, 36).remove(0);
            let screen = calculate_screen_layout(Rect::new(0, 0, 120, 36), &app.theme_config, 1.0);
            assert!(screen.main.contains(placement.rect.as_position()));
            assert!(placement.rect.right() <= screen.main.right());
            assert!(placement.rect.bottom() <= screen.main.bottom());
            assert!(!screen.sidebar.unwrap().intersects(placement.rect));
        }
    }

    #[test]
    fn code_action_regions_follow_rendered_blocks_and_scrolling() {
        let mut app = App::default();
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: Role::Assistant,
            body: format!(
                "{}\n```bash\necho hello\n```\n{}",
                "before\n".repeat(15),
                "after\n".repeat(15)
            ),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut samples = Vec::new();
        let mut saw_run = false;
        for scroll in 0..25 {
            app.scroll = scroll;
            let mut artifacts = RenderArtifacts::default();
            terminal
                .draw(|frame| artifacts = render(frame, &app))
                .unwrap();
            saw_run |= artifacts
                .code_regions
                .iter()
                .any(|region| region.action == Some(2));
            if let Some(block) = artifacts.code_regions.last() {
                samples.push((scroll, block.block_index, block.rect.y));
            }
        }
        assert!(!samples.is_empty());
        assert!(samples.iter().all(|(_, block, _)| *block == 0));
        assert!(samples.iter().all(|(_, _, y)| *y < 30));
        assert!(saw_run);
    }

    #[test]
    fn chat_renders_work_proposal_but_hides_tool_activity() {
        let mut app = App::default();
        app.chats[0].tool_calls_visible = true;
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: Role::Assistant,
            body: "I suggest switching modes.".into(),
            usage: None,
            tools: vec!["Running read_file…".into()],
            response_parts: vec![
                crate::app::ResponsePart::Text("I suggest switching modes.".into()),
                crate::app::ResponsePart::Tool("Running read_file…".into()),
                crate::app::ResponsePart::WorkModeProposalFor(
                    "/home/cranky/Development/example".into(),
                ),
            ],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        let backend = TestBackend::new(100, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("Switch to Work Mode for: /home/cranky/Development/example"));
        assert!(!text.contains("Running read_file"));
        assert!(!text.contains("Ctrl+W"));
        assert_eq!(artifacts.work_mode_switches.len(), 1);
        assert_eq!(artifacts.work_mode_switches[0].0.width, 14);
        assert_eq!(
            artifacts.work_mode_switches[0].1,
            "/home/cranky/Development/example"
        );

        app.chats[0].work_mode = true;
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert!(artifacts.work_mode_switches.is_empty());
    }

    #[test]
    fn work_chat_replaces_tool_rows_with_duration_and_panel_uses_configured_icons() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.theme_config.work_activity_panel = false;
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: Role::Assistant,
            body: "BeforeAfter".into(),
            usage: None,
            tools: vec![],
            response_parts: vec![
                crate::app::ResponsePart::Text("Before".into()),
                crate::app::ResponsePart::WorkTool(crate::app::WorkToolActivity {
                    id: "call-1".into(),
                    name: "read_file".into(),
                    label: "Read".into(),
                    arguments: serde_json::json!({"path":"secret.rs"}),
                    result: None,
                    detail: "secret.rs".into(),
                    status: crate::app::WorkToolStatus::Success,
                    elapsed_ms: 1_500,
                }),
                crate::app::ResponsePart::WorkSeparator(1_500),
                crate::app::ResponsePart::Text("After".into()),
            ],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains(" Worked for 2s "));
        assert!(text.contains("─ Worked for 2s ─"));
        assert!(!text.contains("---- Worked"));
        assert!(!text.contains("secret.rs"));
        assert!(artifacts.work_activity_rect.is_none());

        app.theme_config.work_activity_panel = true;
        app.theme_config.icon_style = crate::theme::IconStyle::NerdFont;
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("ACTIVITY"));
        assert!(text.contains("secret.rs"));
        assert!(text.contains(Icons::for_style(crate::theme::IconStyle::NerdFont).success()));
        assert!(artifacts.work_activity_rect.is_some());
    }

    #[test]
    fn work_activity_uses_a_divider_and_prioritizes_recent_tools() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.theme_config.conversation_layout = ConversationLayout::Left;
        app.theme_config.icon_style = crate::theme::IconStyle::None;
        app.chats[0].context_used_tokens = 25;
        app.chats[0].context_limit_tokens = 100;
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: Role::Assistant,
            body: String::new(),
            usage: None,
            tools: vec![],
            response_parts: (0..14)
                .map(|index| {
                    crate::app::ResponsePart::WorkTool(crate::app::WorkToolActivity {
                        id: format!("call-{index}"),
                        name: "read_file".into(),
                        label: format!("Read {index}"),
                        arguments: serde_json::json!({"path":format!("file-{index}.rs")}),
                        result: None,
                        detail: format!("file-{index}.rs"),
                        status: crate::app::WorkToolStatus::Success,
                        elapsed_ms: 100,
                    })
                })
                .collect(),
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        let theme = app.theme();
        let backend = TestBackend::new(34, 18);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| render_work_activity(frame, frame.area(), &app, &theme, &mut artifacts))
            .unwrap();

        let text = rendered_text(&terminal);
        let status = text.find("STATUS").unwrap();
        let context = text.find("CONTEXT").unwrap();
        let tools = text.find("TOOLS").unwrap();
        assert!(status < context && context < tools);
        assert!(!text.contains("CHANGES"));
        assert!(!text.contains("TOOLS USED"));
        assert!(text.contains("Previously used 6 tools"));
        assert!(!text.contains("file-5.rs"));
        assert!(text.contains("file-6.rs"));

        let buffer = terminal.backend().buffer();
        assert!((0..18).all(|y| buffer.cell((0, y)).unwrap().symbol() == "│"));
        assert_eq!(buffer.cell((2, 10)).unwrap().fg, theme.surface_high);
    }

    #[test]
    fn work_tool_rows_highlight_and_open_an_anchored_scrollable_detail() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.theme_config.conversation_layout = ConversationLayout::Left;
        app.theme_config.icon_style = crate::theme::IconStyle::None;
        let long_argument = (0..40)
            .map(|index| format!("argument-{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let long_result = (0..160)
            .map(|index| format!("result-{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: Role::Assistant,
            body: String::new(),
            usage: None,
            tools: vec![],
            response_parts: vec![crate::app::ResponsePart::WorkTool(
                crate::app::WorkToolActivity {
                    id: "call-detail".into(),
                    name: "read_file".into(),
                    label: "Read".into(),
                    arguments: serde_json::json!({
                        "path": "src/main.rs",
                        "selection": long_argument,
                    }),
                    result: Some(serde_json::json!({"content": long_result})),
                    detail: "src/main.rs".into(),
                    status: crate::app::WorkToolStatus::Success,
                    elapsed_ms: 50,
                },
            )],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });

        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let tool_row = artifacts.work_tool_regions[0].0;
        app.hover_position = Some((tool_row.x, tool_row.y));
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((tool_row.x, tool_row.y))
                .unwrap()
                .bg,
            app.theme().surface_high
        );

        app.open_work_tool_detail("call-detail".into());
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let popup = artifacts.modal_rect.unwrap();
        assert!(popup.right() < tool_row.x);
        assert!(artifacts.work_tool_call_max_scroll > 0);
        assert!(artifacts.work_tool_result_max_scroll > 0);
        let text = rendered_text(&terminal);
        assert!(text.contains("TOOL CALL"));
        assert!(text.contains("RETURN"));
        assert!(text.contains("src/main.rs"));
        assert!(text.contains("result-0"));
    }

    #[test]
    fn generated_image_tool_detail_places_its_preview_inside_the_popup() {
        let path = std::env::temp_dir().join(format!(
            "reca-work-tool-preview-{}.png",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&path, [0_u8]).unwrap();
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: Role::Assistant,
            body: String::new(),
            usage: None,
            tools: vec![],
            response_parts: vec![crate::app::ResponsePart::WorkTool(
                crate::app::WorkToolActivity {
                    id: "call-image".into(),
                    name: "generate_image".into(),
                    label: "Generate image".into(),
                    arguments: serde_json::json!({"prompt":"A calm lake"}),
                    result: Some(serde_json::json!({
                        "path": path,
                        "mime_type": "image/png",
                        "size_bytes": 1,
                        "width": 640,
                        "height": 360,
                    })),
                    detail: "preview.png".into(),
                    status: crate::app::WorkToolStatus::Success,
                    elapsed_ms: 100,
                },
            )],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        app.open_work_tool_detail("call-image".into());

        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let popup = artifacts.modal_rect.unwrap();
        let placement = artifacts.image_placements.first().unwrap();
        assert!(popup.contains(placement.rect.as_position()));
        assert!(popup.contains((placement.rect.right() - 1, placement.rect.bottom() - 1).into()));
        std::fs::remove_file(&placement.attachment.path).unwrap();
    }

    #[test]
    fn work_duration_separator_centers_text_inside_a_line() {
        let theme = App::default().theme();
        let mut lines = Vec::new();
        append_work_separator(&mut lines, 1_500, 31, &theme);
        let text = lines[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        let label_start = text.chars().take_while(|ch| *ch == '─').count();
        let right_line = text.chars().rev().take_while(|ch| *ch == '─').count();
        assert_eq!(text.width(), 31);
        assert!(label_start.abs_diff(right_line) <= 1);
        assert!(text.starts_with('─') && text.ends_with('─'));
    }

    #[test]
    fn work_checklist_is_anchored_to_the_activity_rail() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.chats[0].tasks = vec![
            crate::app::WorkTask {
                id: uuid::Uuid::new_v4(),
                title: "Inspect the UI".into(),
                details: None,
                status: crate::app::TaskStatus::Completed,
                note: None,
            },
            crate::app::WorkTask {
                id: uuid::Uuid::new_v4(),
                title: "Update the visuals".into(),
                details: None,
                status: crate::app::TaskStatus::Active,
                note: None,
            },
        ];
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut with_tasks = RenderArtifacts::default();
        terminal
            .draw(|frame| with_tasks = render(frame, &app))
            .unwrap();

        let activity = with_tasks.work_activity_rect.unwrap();
        let checklist = with_tasks.checklist_region.unwrap();
        assert!(activity.contains(checklist.as_position()));
        assert!(checklist.right() <= activity.right());
        assert_eq!(checklist.bottom(), activity.bottom());
        let text = rendered_text(&terminal);
        assert!(text.contains("CHECKLIST"));
        assert!(text.contains("Inspect the UI"));
        assert!(text.contains("Update the visuals"));

        let conversation_height = with_tasks.conversation_viewport_height;
        app.chats[0].tasks.clear();
        let mut without_tasks = RenderArtifacts::default();
        terminal
            .draw(|frame| without_tasks = render(frame, &app))
            .unwrap();
        assert!(without_tasks.checklist_region.is_none());
        assert_eq!(
            conversation_height,
            without_tasks.conversation_viewport_height
        );
    }

    #[test]
    fn permission_prompts_use_stacked_clickable_actions() {
        let mut app = App::default();
        app.overlay_selection = 0;
        let (command_responder, _command_response) = tokio::sync::oneshot::channel();
        app.command_confirmation = Some(crate::app::CommandConfirmation {
            command: "echo \"hello\"".into(),
            cwd: "/tmp/project".into(),
            responder: command_responder,
        });
        let theme = app.theme();
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| render_command_confirm(frame, &app, &theme, &mut artifacts))
            .unwrap();

        let text = rendered_text(&terminal);
        assert!(text.contains("RECA Wants to run this:"));
        assert!(text.contains("echo \"hello\""));
        assert!(text.contains("Allow for chat"));
        assert_eq!(artifacts.select_options.len(), 3);
        let buttons = artifacts
            .select_options
            .iter()
            .map(|(rect, _)| *rect)
            .collect::<Vec<_>>();
        assert!(buttons.iter().all(|button| button.height == 3));
        assert!(
            buttons
                .windows(2)
                .all(|pair| pair[1].y == pair[0].bottom() + 1)
        );
        assert!(
            buttons
                .iter()
                .all(|button| button.x == buttons[0].x && button.width == buttons[0].width)
        );
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell(buttons[0].as_position())
                .unwrap()
                .fg,
            theme.accent
        );

        app.overlay = Overlay::CommandConfirm;
        let mut anchored = RenderArtifacts::default();
        terminal
            .draw(|frame| anchored = render(frame, &app))
            .unwrap();
        let composer = anchored.composer_rect.unwrap();
        let prompt = anchored.modal_rect.unwrap();
        assert_eq!(prompt.bottom() + 1, composer.y);
        assert!(prompt.width <= composer.width);
        assert!((prompt.x + prompt.width / 2).abs_diff(composer.x + composer.width / 2) <= 1);

        app.command_confirmation = None;
        let (filesystem_responder, _filesystem_response) = tokio::sync::oneshot::channel();
        app.filesystem_confirmation = Some(crate::app::FilesystemConfirmation {
            action: "Edit src/ui.rs".into(),
            path: "src/ui.rs".into(),
            operation: "modify".into(),
            preview: "+ improved visuals".into(),
            responder: filesystem_responder,
        });
        artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| render_filesystem_confirm(frame, &app, &theme, &mut artifacts))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("RECA Wants to edit this:"));
        assert!(text.contains("+ improved visuals"));
        assert_eq!(artifacts.select_options.len(), 3);
    }

    #[test]
    fn memory_star_map_exposes_linked_cards_nodes_and_editor_actions() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        let mut first = app.memory_draft.clone();
        first.id = "first".into();
        first.content = "Prefers calm dark terminal themes".into();
        first.generated.short_title = "Calm themes".into();
        first.generated.emoji = "🌙".into();
        first.generated.related_ids = vec!["second".into()];
        first.map.x = -8;
        let mut second = app.memory_draft.clone();
        second.id = "second".into();
        second.content = "Uses a blue terminal palette".into();
        second.generated.short_title = "Blue palette".into();
        second.generated.emoji = "🎨".into();
        second.map.x = 8;
        second.map.y = 3;
        app.memories = vec![first, second];
        app.overlay = Overlay::Memories;
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("Calm themes"));
        assert!(text.contains("Blue palette"));
        assert_eq!(artifacts.memory_card_regions.len(), 2);
        assert_eq!(artifacts.memory_node_regions.len(), 2);
        assert!(artifacts.memory_map_rect.is_some());

        app.begin_memory(Some(0));
        artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert!(rendered_text(&terminal).contains("Go to conversation"));
        assert!(
            artifacts
                .memory_editor_regions
                .iter()
                .any(|(_, field)| *field == 9)
        );
    }

    #[test]
    fn memory_manager_shows_search_selection_count_and_scrollbar_without_footer_help() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        app.overlay = Overlay::Memories;
        app.memory_query = "memory search".chars().collect();
        app.memory_query_cursor = 6;
        app.memory_query_selection_anchor = Some(0);
        for index in 0..12 {
            let mut memory = app.memory_draft.clone();
            memory.id = format!("listed-{index}");
            memory.content = format!("Memory content {index}");
            memory.generated.emoji = "🧠".into();
            memory.generated.short_title = format!("Memory {index}");
            memory.map.y = (index * 2) as i32;
            app.memories.push(memory);
        }
        app.memory_total = app.memories.len();
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("12 Total Memories"));
        assert!(!text.contains("Ctrl+E inspect"));
        assert!(artifacts.memory_scrollbar_rect.is_some());
        assert!(artifacts.memory_list_visible < app.memories.len());
        let search = artifacts.memory_search_inner.unwrap();
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((search.x, search.y))
                .unwrap()
                .bg,
            app.theme().accent
        );
    }

    #[test]
    fn memory_labels_use_display_width_and_stay_inside_every_map_edge() {
        let mut app = App::default();
        let cases = [
            (-14, -4, "🧠", "非常に長い記憶"),
            (14, -2, "🌌", "Wide constellation"),
            (-14, 0, "🛠️", "Tool preferences"),
            (14, 2, "🎨", "色 palette"),
            (0, 4, "✨", "Centered memory"),
        ];
        app.memories = cases
            .into_iter()
            .enumerate()
            .map(|(index, (x, y, emoji, title))| {
                let mut memory = app.memory_draft.clone();
                memory.id = format!("memory-{index}");
                memory.generated.emoji = emoji.into();
                memory.generated.short_title = title.into();
                memory.map.x = x;
                memory.map.y = y;
                memory
            })
            .collect();
        let map = Rect::new(10, 5, 30, 10);
        let nodes = memory_node_layouts(&app, map);
        assert_eq!(nodes.len(), cases.len());
        assert!(nodes.iter().all(|node| {
            node.rect.x >= map.x
                && node.rect.right() <= map.right()
                && node.rect.y >= map.y
                && node.rect.bottom() <= map.bottom()
                && usize::from(node.rect.width) == UnicodeWidthStr::width(node.label.as_str())
        }));
        assert_eq!(nodes[4].label, "✨ Centered memory");
        for node in &nodes[..4] {
            let memory = &app.memories[node.index];
            let full_label = format!(
                "{} {}",
                memory.generated.emoji, memory.generated.short_title
            );
            assert!(
                UnicodeWidthStr::width(node.label.as_str())
                    < UnicodeWidthStr::width(full_label.as_str())
            );
            assert!(node.label.ends_with('…'));
        }
        assert_eq!(
            nodes
                .iter()
                .map(|node| node.rect.y)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            nodes.len()
        );
    }

    #[test]
    fn memory_connections_route_around_labels_and_map_all_junctions() {
        assert_eq!(connection_glyph(NORTH | EAST | SOUTH), "├");
        assert_eq!(connection_glyph(NORTH | WEST | SOUTH), "┤");
        assert_eq!(connection_glyph(EAST | SOUTH | WEST), "┬");
        assert_eq!(connection_glyph(EAST | NORTH | WEST), "┴");
        assert_eq!(connection_glyph(NORTH | EAST | SOUTH | WEST), "┼");
        let map = Rect::new(0, 0, 32, 12);
        let source = Rect::new(2, 5, 8, 1);
        let target = Rect::new(23, 5, 7, 1);
        let obstacle = Rect::new(13, 4, 7, 1);
        let mut blocked = std::collections::HashSet::new();
        for rect in [source, target, obstacle] {
            blocked.extend((rect.x..rect.right()).map(|x| (x, rect.y)));
        }
        let route = route_memory_connection(map, &blocked, source, target).unwrap();
        assert!(route.cells.iter().all(|cell| !blocked.contains(cell)));
        let mut cells = std::collections::HashMap::new();
        add_connection_route(&mut cells, &route);
        assert!(cells.values().all(|directions| *directions != 0));
    }

    #[test]
    fn memory_map_erases_stale_border_cells_before_redrawing() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        let map = Rect::new(5, 3, 36, 12);
        let stale_rows = std::iter::repeat_n("│".repeat(map.width as usize), map.height as usize)
            .collect::<Vec<_>>()
            .join("\n");
        let mut terminal = Terminal::new(TestBackend::new(50, 20)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new(stale_rows.clone()), map);
                let mut artifacts = RenderArtifacts::default();
                render_memory_map(frame, &app, &app.theme(), &mut artifacts, map);
            })
            .unwrap();
        for y in map.y..map.bottom() {
            for x in map.x..map.right() {
                assert_ne!(
                    terminal.backend().buffer().cell((x, y)).unwrap().symbol(),
                    "│"
                );
            }
        }
    }

    #[test]
    fn memory_star_lifecycle_respects_animation_levels_and_obstacles() {
        let map = Rect::new(2, 3, 70, 20);
        let blocked = [(8, 8), (9, 8), (10, 8)]
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        assert!(
            memory_star_cells(crate::theme::AnimationLevel::Off, map, &blocked, (0, 0), 0)
                .is_empty()
        );
        let reduced = memory_star_cells(
            crate::theme::AnimationLevel::Reduced,
            map,
            &blocked,
            (0, 0),
            0,
        );
        assert_eq!(
            reduced,
            memory_star_cells(
                crate::theme::AnimationLevel::Reduced,
                map,
                &blocked,
                (0, 0),
                900
            )
        );
        assert!(reduced.len() > usize::from(map.width) * usize::from(map.height) / 150);
        assert!(
            reduced
                .iter()
                .all(|(x, y, _, _)| !blocked.contains(&(*x, *y)))
        );

        let &(x, y, symbol, _) = reduced
            .iter()
            .find(|(_, y, _, _)| *y > map.y)
            .expect("deterministic field should contain a movable star");
        let screen_center_x = i32::from(map.x) + i32::from(map.width) / 2;
        let screen_center_y = i32::from(map.y) + i32::from(map.height) / 2;
        let seed = memory_star_seed(
            i32::from(x) - screen_center_x,
            i32::from(y) - screen_center_y,
        );
        let offset = (seed >> 16) % MEMORY_STAR_CYCLE_FRAMES;
        let at_phase =
            |phase| (phase + MEMORY_STAR_CYCLE_FRAMES - offset) % MEMORY_STAR_CYCLE_FRAMES;
        let early =
            memory_star_strength(crate::theme::AnimationLevel::Full, seed, at_phase(1)).unwrap();
        let middle = memory_star_strength(
            crate::theme::AnimationLevel::Full,
            seed,
            at_phase(MEMORY_STAR_FADE_FRAMES / 2),
        )
        .unwrap();
        let peak = memory_star_strength(
            crate::theme::AnimationLevel::Full,
            seed,
            at_phase(MEMORY_STAR_FADE_FRAMES),
        )
        .unwrap();
        let fading = memory_star_strength(
            crate::theme::AnimationLevel::Full,
            seed,
            at_phase(MEMORY_STAR_FADE_FRAMES + MEMORY_STAR_LINGER_FRAMES + 6),
        )
        .unwrap();
        assert!(early < middle && middle < peak && fading < peak);
        assert_eq!(memory_star_symbol(seed), symbol);
        assert!(
            memory_star_strength(
                crate::theme::AnimationLevel::Full,
                seed,
                at_phase(MEMORY_STAR_FADE_FRAMES * 2 + MEMORY_STAR_LINGER_FRAMES),
            )
            .is_none()
        );

        let shifted = memory_star_cells(
            crate::theme::AnimationLevel::Reduced,
            map,
            &blocked,
            (0, 1),
            0,
        );
        assert!(
            shifted
                .iter()
                .any(|star| { star.0 == x && star.1 == y - 1 && star.2 == symbol })
        );
    }

    #[test]
    fn memory_hover_styles_match_rendered_hitboxes() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        for (index, y) in [0, 3].into_iter().enumerate() {
            let mut memory = app.memory_draft.clone();
            memory.id = format!("hover-{index}");
            memory.content = format!("Memory content {index}");
            memory.generated.emoji = "🧭".into();
            memory.generated.short_title = format!("Hover {index}");
            memory.map.x = index as i32 * 12;
            memory.map.y = y;
            app.memories.push(memory);
        }
        app.overlay = Overlay::Memories;
        app.select_memory(0, false);
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let selected_card = artifacts.memory_card_regions[0].0;
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((selected_card.x + 2, selected_card.y + 2))
                .unwrap()
                .bg,
            app.theme().surface
        );
        let hovered_card = artifacts.memory_card_regions[1].0;
        app.hover_position = Some((hovered_card.x + 2, hovered_card.y + 2));
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((hovered_card.x + 2, hovered_card.y + 2))
                .unwrap()
                .bg,
            app.theme().surface_high
        );
        let hovered_node = artifacts
            .memory_node_regions
            .iter()
            .find(|(_, index)| *index == 1)
            .unwrap()
            .0;
        app.hover_position = Some((hovered_node.x, hovered_node.y));
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((hovered_node.x, hovered_node.y))
                .unwrap()
                .bg,
            app.theme().surface_high
        );
    }

    #[test]
    fn every_memory_editor_hitbox_has_hover_feedback() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        let mut memory = app.memory_draft.clone();
        memory.id = "editable".into();
        memory.content = "Editable memory content".into();
        memory.generated.emoji = "✏️".into();
        memory.generated.short_title = "Editable memory".into();
        memory.keywords = vec!["edit".into()];
        app.memories.push(memory);
        app.begin_memory(Some(0));
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        let mut artifacts = RenderArtifacts::default();
        terminal
            .draw(|frame| artifacts = render(frame, &app))
            .unwrap();
        let regions = artifacts.memory_editor_regions.clone();
        assert_eq!(regions.len(), 10);
        for (rect, field) in regions {
            app.memory_field = (field + 1) % 10;
            let point = (rect.x + rect.width / 2, rect.y + rect.height / 2);
            app.hover_position = Some(point);
            terminal.draw(|frame| _ = render(frame, &app)).unwrap();
            // A wide emoji's trailing terminal cell is deliberately blank in
            // Ratatui's completed backend buffer. Hover it, but inspect the
            // leading cell that visibly carries the glyph and its style.
            let visible_point = if field == 0 { (rect.x, point.1) } else { point };
            assert_eq!(
                terminal.backend().buffer().cell(visible_point).unwrap().bg,
                app.theme().surface_high,
                "editor field {field} did not highlight at its visible hitbox"
            );
        }
    }

    #[test]
    fn closing_memory_and_recall_overlays_clears_every_old_glyph() {
        let mut app = App::default();
        app.theme_config.animations = crate::theme::AnimationLevel::Off;
        let mut memory = app.memory_draft.clone();
        memory.id = "stale".into();
        memory.content = "ZZZ_STALE_MEMORY_CONTENT".into();
        memory.generated.emoji = "🧹".into();
        memory.generated.short_title = "ZZZ_STALE_TITLE".into();
        app.memories.push(memory);
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        for overlay in [Overlay::Memories, Overlay::MemoryEdit, Overlay::Recall] {
            app.overlay = overlay;
            terminal.draw(|frame| _ = render(frame, &app)).unwrap();
            app.overlay = Overlay::None;
            terminal.draw(|frame| _ = render(frame, &app)).unwrap();
            let text = rendered_text(&terminal);
            assert!(!text.contains("ZZZ_STALE"));
            assert!(!text.contains("Recall"));
        }
    }
}
