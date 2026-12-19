use crate::{
    app::{App, ConversationFilter, ModelPickerTarget, Overlay},
    keybind::Action,
    provider::{self, ProviderEvent},
    secrets, ui,
};
use anyhow::Result;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::collections::HashMap;
use std::{io, time::Duration};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use uuid::Uuid;

pub async fn run(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    mut app: App,
) -> Result<()> {
    let (provider_tx, mut provider_rx) = tokio::sync::mpsc::unbounded_channel();
    let (request_tx, mut request_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut request_tasks: HashMap<Uuid, tokio::task::JoinHandle<()>> = HashMap::new();
    let mut request_generations = HashMap::new();
    let mut active_request_id = None;
    let mut codex_auth_task = Some(crate::codex::refresh(
        provider_tx.clone(),
        app.codex_auth_epoch,
    ));
    let mut image_renderer = crate::image_render::ImageRenderer::detect();
    if secrets::get_openrouter_key().ok().flatten().is_some() {
        app.models_pending = true;
        app.credits_pending = true;
    }
    while !app.should_quit {
        if app.codex_cancel_login_pending {
            app.codex_cancel_login_pending = false;
            app.codex_auth_epoch += 1;
            if let Some(task) = codex_auth_task.take() {
                task.abort();
            }
            app.codex_status = "Login cancelled".into();
        }
        if app.codex_login_pending || app.codex_logout_pending {
            app.codex_auth_epoch += 1;
            if let Some(task) = codex_auth_task.take() {
                task.abort();
            }
            if app.codex_logout_pending {
                app.codex_connected = false;
                app.codex_limits = Default::default();
                app.models.retain(|m| !provider::is_codex(m));
                let ids: Vec<_> = app
                    .chats
                    .iter()
                    .filter(|c| {
                        provider::is_codex(
                            app.runtime(c.id)
                                .and_then(|s| s.request_model_override.as_deref())
                                .unwrap_or(&c.model),
                        )
                    })
                    .map(|c| c.id)
                    .collect();
                for id in ids {
                    if let Some(state) = app.chat_runtime.get_mut(&id) {
                        state.request_pending = false;
                    }
                    if app.active_chat_id() == id {
                        app.request_pending = false;
                    }
                    if let Some(task) = request_tasks.remove(&id) {
                        task.abort();
                    }
                    request_generations.remove(&id);
                    if active_request_id == Some(id) {
                        active_request_id = None;
                    }
                    if app.is_chat_thinking(id) {
                        app.fail_stream_for(id, "Codex signed out".into());
                    }
                }
                app.codex_status = "Signing out…".into();
                codex_auth_task = Some(crate::codex::logout(
                    provider_tx.clone(),
                    app.codex_auth_epoch,
                ));
            } else {
                app.codex_status = "Starting ChatGPT login…".into();
                codex_auth_task = Some(crate::codex::login(
                    provider_tx.clone(),
                    app.codex_auth_epoch,
                ));
            }
            app.codex_login_pending = false;
            app.codex_logout_pending = false;
        }
        let idea_chat_id = app.active_chat_id();
        if app.new_chat_suggestions
            && !app.idea_model.is_empty()
            && app.chat().messages.is_empty()
            && !app.chat().ideas_generated
            && !app.idea_pending_chats.contains(&idea_chat_id)
        {
            let context = provider::idea_context(&app.chats, idea_chat_id);
            app.idea_pending_chats.insert(idea_chat_id);
            if context.is_empty() {
                app.chats[app.active_chat].ideas_generated = true;
                app.idea_pending_chats.remove(&idea_chat_id);
            } else if let Ok(Some(key)) = provider::credential(&app.idea_model) {
                provider::generate_ideas(
                    key,
                    app.idea_model.clone(),
                    app.language,
                    idea_chat_id,
                    context,
                    provider_tx.clone(),
                );
            } else {
                app.idea_pending_chats.remove(&idea_chat_id);
            }
        }
        app.sync_animations();
        if let Err(error) = image_renderer.begin_frame() {
            app.flash(format!("Kitty image previews disabled: {error}"));
        }
        let mut artifacts = ui::RenderArtifacts::default();
        terminal.draw(|frame| artifacts = ui::render(frame, &app))?;
        app.editor_width = artifacts.editor_width.max(1);
        app.work_tool_call_scroll = app
            .work_tool_call_scroll
            .min(artifacts.work_tool_call_max_scroll);
        app.work_tool_result_scroll = app
            .work_tool_result_scroll
            .min(artifacts.work_tool_result_max_scroll);
        app.record_conversation_viewport(
            artifacts.conversation_height,
            artifacts.conversation_viewport_height,
        );
        if let Err(error) = image_renderer.render(&app, &artifacts.image_placements) {
            app.flash(format!("Kitty image previews disabled: {error}"));
        }
        let frame_wait = if app.memory_stars_are_only_animation() {
            Duration::from_millis(50)
        } else if app.animations_active() {
            Duration::from_millis(16)
        } else if app.any_chat_thinking()
            && app.theme_config.animations == crate::theme::AnimationLevel::Full
        {
            Duration::from_millis(50)
        } else if app.any_chat_thinking()
            && app.theme_config.animations == crate::theme::AnimationLevel::Reduced
        {
            Duration::from_millis(180)
        } else if app.audio_is_playing() {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };
        if event::poll(frame_wait)? {
            let input_event = event::read()?;
            match input_event {
                Event::Key(key)
                    if key.kind == KeyEventKind::Press
                        && app.overlay == Overlay::None
                        && key.code == KeyCode::Char('b')
                        && key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    let visible = artifacts
                        .code_regions
                        .iter()
                        .map(|region| region.block_index)
                        .min()
                        .unwrap_or(0);
                    app.open_code_actions(visible);
                }
                Event::Key(key) if key.kind == KeyEventKind::Press => handle_key(&mut app, key),
                Event::Paste(text) => handle_paste(&mut app, &text),
                Event::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::Moved => app.hover_position = Some((mouse.column, mouse.row)),
                    MouseEventKind::Down(MouseButton::Left)
                        if artifacts
                            .web_source_regions
                            .iter()
                            .any(|(rect, _)| rect.contains((mouse.column, mouse.row).into())) =>
                    {
                        if let Some((_, url)) = artifacts
                            .web_source_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                            && let Err(error) = crate::web::open_source(url)
                        {
                            app.flash(error);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if app.overlay != Overlay::None
                            && app.overlay != Overlay::Select
                            && !artifacts.settings_nav_regions.iter().any(|(rect, _)| {
                                rect.contains((mouse.column, mouse.row).into())
                            })
                            && artifacts.modal_rect.is_some_and(|rect| {
                                !rect.contains((mouse.column, mouse.row).into())
                            }) =>
                    {
                        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if artifacts
                            .settings_nav_regions
                            .iter()
                            .any(|(rect, _)| rect.contains((mouse.column, mouse.row).into())) =>
                    {
                        if let Some((_, index)) = artifacts
                            .settings_nav_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            open_settings_category(&mut app, *index);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if matches!(
                            app.overlay,
                            Overlay::FilesystemConfirm | Overlay::CommandConfirm
                        ) =>
                    {
                        if let Some((_, index)) = artifacts
                            .select_options
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.overlay_selection = *index;
                            handle_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if app.overlay == Overlay::MemoryEdit =>
                    {
                        if let Some((_, field)) = artifacts
                            .memory_editor_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.memory_field = *field;
                            handle_memory_edit(
                                &mut app,
                                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                            );
                        }
                    }
                    MouseEventKind::ScrollUp if app.overlay == Overlay::Memories => {
                        if artifacts
                            .memory_list_rect
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.cancel_memory_click();
                            app.scroll_memory_list(false, artifacts.memory_list_visible);
                        }
                    }
                    MouseEventKind::ScrollDown if app.overlay == Overlay::Memories => {
                        if artifacts
                            .memory_list_rect
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.cancel_memory_click();
                            app.scroll_memory_list(true, artifacts.memory_list_visible);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left) if app.overlay == Overlay::Memories => {
                        let point = (mouse.column, mouse.row).into();
                        app.memory_list_dragging = false;
                        if let Some((_, index)) = artifacts
                            .memory_card_regions
                            .iter()
                            .find(|(rect, _)| rect.contains(point))
                        {
                            let index = *index;
                            let double_click = app.register_memory_click(index);
                            app.select_memory(index, true);
                            app.memory_map_drag = None;
                            if double_click {
                                app.begin_memory(Some(index));
                            }
                        } else if let Some((_, index)) = artifacts
                            .memory_node_regions
                            .iter()
                            .find(|(rect, _)| rect.contains(point))
                        {
                            let index = *index;
                            let double_click = app.register_memory_click(index);
                            app.select_memory(index, false);
                            if double_click {
                                app.memory_map_drag = None;
                                app.begin_memory(Some(index));
                            } else if let Some(memory) = app.memories.get(index) {
                                app.memory_map_drag = Some(crate::app::MemoryMapDrag {
                                    kind: crate::app::MemoryMapDragKind::Node(memory.id.clone()),
                                    start_column: mouse.column,
                                    start_row: mouse.row,
                                    origin_x: memory.map.x,
                                    origin_y: memory.map.y,
                                });
                            }
                        } else if let Some(search) = artifacts
                            .memory_search_inner
                            .filter(|rect| rect.contains(point))
                        {
                            app.clear_memory_selection();
                            app.memory_map_drag = None;
                            let target = usize::from(mouse.column.saturating_sub(search.x));
                            let mut width = 0;
                            let mut cursor = artifacts
                                .memory_query_view_start
                                .min(app.memory_query.len());
                            for character in app.memory_query.iter().skip(cursor) {
                                let character_width = character.width().unwrap_or(0);
                                if width + character_width / 2 >= target {
                                    break;
                                }
                                width += character_width;
                                cursor += 1;
                            }
                            app.memory_query_cursor = cursor;
                            app.memory_query_selection_anchor = None;
                        } else if let Some(scrollbar) = artifacts
                            .memory_scrollbar_rect
                            .filter(|rect| rect.contains(point))
                        {
                            app.clear_memory_selection();
                            app.memory_map_drag = None;
                            app.memory_list_dragging = true;
                            app.scroll_memory_list_to(
                                mouse.row.saturating_sub(scrollbar.y),
                                scrollbar.height,
                                artifacts.memory_list_visible,
                            );
                        } else if artifacts
                            .memory_map_rect
                            .is_some_and(|rect| rect.contains(point))
                        {
                            app.clear_memory_selection();
                            app.memory_map_drag = Some(crate::app::MemoryMapDrag {
                                kind: crate::app::MemoryMapDragKind::Pan,
                                start_column: mouse.column,
                                start_row: mouse.row,
                                origin_x: app.memory_map_center_x,
                                origin_y: app.memory_map_center_y,
                            });
                        } else {
                            app.clear_memory_selection();
                            app.memory_map_drag = None;
                        }
                    }
                    MouseEventKind::Drag(MouseButton::Left)
                        if app.overlay == Overlay::Memories && app.memory_list_dragging =>
                    {
                        app.cancel_memory_click();
                        if let Some(scrollbar) = artifacts.memory_scrollbar_rect {
                            app.scroll_memory_list_to(
                                mouse.row.saturating_sub(scrollbar.y),
                                scrollbar.height,
                                artifacts.memory_list_visible,
                            );
                        }
                    }
                    MouseEventKind::Drag(MouseButton::Left)
                        if app.overlay == Overlay::Memories && app.memory_map_drag.is_some() =>
                    {
                        app.cancel_memory_click();
                        let drag = app.memory_map_drag.clone().expect("checked above");
                        let delta_x = i32::from(mouse.column) - i32::from(drag.start_column);
                        let delta_y = i32::from(mouse.row) - i32::from(drag.start_row);
                        match drag.kind {
                            crate::app::MemoryMapDragKind::Pan => {
                                app.memory_map_center_x = drag.origin_x.saturating_sub(delta_x);
                                app.memory_map_center_y = drag.origin_y.saturating_sub(delta_y);
                            }
                            crate::app::MemoryMapDragKind::Node(id) => {
                                let occupied = app
                                    .memories
                                    .iter()
                                    .filter(|memory| memory.id != id)
                                    .map(|memory| memory.map.y)
                                    .collect::<Vec<_>>();
                                let proposed_y = drag.origin_y.saturating_add(delta_y);
                                let safe_y =
                                    crate::memory::collision_free_map_y(proposed_y, &occupied);
                                if let Some(memory) =
                                    app.memories.iter_mut().find(|memory| memory.id == id)
                                {
                                    memory.map.x = drag.origin_x.saturating_add(delta_x);
                                    memory.map.y = safe_y;
                                }
                            }
                        }
                    }
                    MouseEventKind::Up(MouseButton::Left)
                        if app.overlay == Overlay::Memories && app.memory_list_dragging =>
                    {
                        app.memory_list_dragging = false;
                    }
                    MouseEventKind::Up(MouseButton::Left)
                        if app.overlay == Overlay::Memories && app.memory_map_drag.is_some() =>
                    {
                        if let Some(crate::app::MemoryMapDrag {
                            kind: crate::app::MemoryMapDragKind::Node(id),
                            ..
                        }) = app.memory_map_drag.take()
                            && let Some(memory) = app.memories.iter().find(|memory| memory.id == id)
                            && let Some(preset_id) = app.chat().preset_id
                        {
                            let (x, y) = (memory.map.x, memory.map.y);
                            match crate::memory::update_map_position(
                                &id,
                                &preset_id.to_string(),
                                x,
                                y,
                            ) {
                                Ok(Some(position)) => {
                                    if let Some(memory) =
                                        app.memories.iter_mut().find(|memory| memory.id == id)
                                    {
                                        memory.map = position;
                                    }
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    app.flash(format!("Could not save map position: {error}"))
                                }
                            }
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if matches!(
                            app.overlay,
                            Overlay::Settings
                                | Overlay::ModelSettings
                                | Overlay::Preferences
                                | Overlay::SearchSettings
                                | Overlay::Presets
                                | Overlay::Appearance
                                | Overlay::Recall
                                | Overlay::Keybinds
                        ) =>
                    {
                        if let Some((_, index)) = artifacts
                            .overlay_rows
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            match app.overlay {
                                Overlay::SearchSettings => app.search_field = *index,
                                Overlay::Recall => app.recall_field = *index,
                                _ => app.overlay_selection = *index,
                            }
                            handle_overlay(
                                &mut app,
                                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                            );
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if app.overlay == Overlay::TextActions =>
                    {
                        if let Some((_, index)) = artifacts
                            .select_options
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.overlay_selection = *index;
                            apply_text_action(&mut app);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if app.overlay == Overlay::ConversationActions =>
                    {
                        if let Some((_, index)) = artifacts
                            .select_options
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.overlay_selection = *index;
                            run_conversation_action(&mut app, *index);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if app.overlay == Overlay::WorkToolDetail =>
                    {
                        let point = (mouse.column, mouse.row).into();
                        if let Some((_, attachment_id)) = artifacts
                            .audio_regions
                            .iter()
                            .find(|(rect, _)| rect.contains(point))
                        {
                            app.toggle_audio(*attachment_id);
                        } else if artifacts
                            .work_tool_call_rect
                            .is_some_and(|rect| rect.contains(point))
                        {
                            app.work_tool_detail_section = 0;
                        } else if artifacts
                            .work_tool_result_rect
                            .is_some_and(|rect| rect.contains(point))
                        {
                            app.work_tool_detail_section = 1;
                        }
                    }
                    MouseEventKind::Drag(MouseButton::Left)
                        if app.text_selection_anchor.is_some() =>
                    {
                        if let Some((index, _)) = artifacts
                            .conversation_text_rows
                            .iter()
                            .enumerate()
                            .find(|(_, row)| row.rect.contains((mouse.column, mouse.row).into()))
                        {
                            let column = display_column_in_row(
                                &artifacts.conversation_text_rows[index],
                                mouse.column,
                            );
                            app.text_selection_current = Some((index, column));
                            app.text_selection_dragged =
                                app.text_selection_anchor != app.text_selection_current;
                            if app.text_selection_dragged {
                                app.text_selection_whole_message = None;
                            }
                        }
                    }
                    MouseEventKind::Up(MouseButton::Left)
                        if app.text_selection_anchor.is_some() =>
                    {
                        if let (Some(a), Some(b)) =
                            (app.text_selection_anchor, app.text_selection_current)
                        {
                            if app.text_selection_whole_message.is_none() {
                                app.selected_text = if app.text_selection_dragged {
                                    selected_display_text(&artifacts.conversation_text_rows, a, b)
                                } else {
                                    String::new()
                                };
                            }
                        }
                    }
                    MouseEventKind::Down(MouseButton::Right)
                        if app.overlay == Overlay::None
                            && !app.selected_text.is_empty()
                            && !artifacts.conversation_regions.iter().any(|(rect, _)| {
                                rect.contains((mouse.column, mouse.row).into())
                            }) =>
                    {
                        app.overlay_selection = 0;
                        app.text_actions_position = Some((mouse.column, mouse.row));
                        app.overlay = Overlay::TextActions;
                    }
                    MouseEventKind::Down(MouseButton::Right) if app.overlay == Overlay::None => {
                        if let Some((_, index)) = artifacts
                            .conversation_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.conversation_actions_target = Some(*index);
                            app.conversation_actions_position = Some((mouse.column, mouse.row));
                            app.overlay_selection = 0;
                            app.overlay = Overlay::ConversationActions;
                        }
                    }
                    MouseEventKind::ScrollUp if app.overlay == Overlay::Select => {
                        handle_select(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
                    }
                    MouseEventKind::ScrollDown if app.overlay == Overlay::Select => {
                        handle_select(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                    }
                    MouseEventKind::Down(MouseButton::Left) if app.overlay == Overlay::Select => {
                        if let Some((_, index)) = artifacts
                            .select_options
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            if let Some(select) = app.select.as_mut() {
                                select.selected = *index;
                            }
                            app.overlay_selection = *index;
                            app.close_select(true);
                        }
                    }
                    MouseEventKind::ScrollUp if app.overlay == Overlay::WorkToolDetail => {
                        let point = (mouse.column, mouse.row).into();
                        if artifacts
                            .work_tool_call_rect
                            .is_some_and(|rect| rect.contains(point))
                        {
                            app.work_tool_detail_section = 0;
                            app.work_tool_call_scroll = app.work_tool_call_scroll.saturating_sub(3);
                        } else {
                            app.work_tool_detail_section = 1;
                            app.work_tool_result_scroll =
                                app.work_tool_result_scroll.saturating_sub(3);
                        }
                    }
                    MouseEventKind::ScrollDown if app.overlay == Overlay::WorkToolDetail => {
                        let point = (mouse.column, mouse.row).into();
                        if artifacts
                            .work_tool_call_rect
                            .is_some_and(|rect| rect.contains(point))
                        {
                            app.work_tool_detail_section = 0;
                            app.work_tool_call_scroll = app
                                .work_tool_call_scroll
                                .saturating_add(3)
                                .min(artifacts.work_tool_call_max_scroll);
                        } else {
                            app.work_tool_detail_section = 1;
                            app.work_tool_result_scroll = app
                                .work_tool_result_scroll
                                .saturating_add(3)
                                .min(artifacts.work_tool_result_max_scroll);
                        }
                    }
                    MouseEventKind::ScrollUp
                        if artifacts.sidebar_rect.is_some_and(|rect| {
                            rect.contains((mouse.column, mouse.row).into())
                        }) =>
                    {
                        app.sidebar_scroll = app.sidebar_scroll.saturating_sub(3)
                    }
                    MouseEventKind::ScrollDown
                        if artifacts.sidebar_rect.is_some_and(|rect| {
                            rect.contains((mouse.column, mouse.row).into())
                        }) =>
                    {
                        app.sidebar_scroll =
                            (app.sidebar_scroll + 3).min(app.chats.len().saturating_sub(1))
                    }
                    MouseEventKind::ScrollUp => app.scroll_conversation_up(3),
                    MouseEventKind::ScrollDown => app.scroll_conversation_down(3),
                    MouseEventKind::Down(MouseButton::Left) if app.overlay == Overlay::None => {
                        if let Some((_, id)) = artifacts
                            .work_tool_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.open_work_tool_detail(id.clone());
                        } else if artifacts
                            .composer_model
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            open_quick_model_picker(&mut app);
                        } else if artifacts
                            .composer_reasoning
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            let model = app.chat().model.clone();
                            if app.reasoning_models.contains(&model) {
                                app.open_select(
                                    crate::app::SelectKind::ReasoningLevel,
                                    Overlay::None,
                                    0,
                                );
                            }
                        } else if artifacts
                            .composer_search
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            let enabled = !app.chat().web_search_enabled;
                            app.chats[app.active_chat].web_search_enabled = enabled;
                            app.dirty = true;
                        } else if let Some((_, index)) = artifacts
                            .idea_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            if let Some(idea) = app.chat().idea_suggestions.get(*index).cloned() {
                                app.input = idea.prompt.chars().collect();
                                app.cursor = app.input.len();
                                app.idea_drawer_focused = false;
                            }
                        } else if let Some((_, attachment_id)) = artifacts
                            .audio_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.toggle_audio(*attachment_id);
                        } else if let Some((_, path)) = artifacts
                            .work_mode_switches
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.enable_work_mode_at_path(path);
                        } else if artifacts
                            .jump_to_bottom
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.jump_to_bottom();
                        } else if let Some((_, index)) = artifacts
                            .conversation_regions
                            .iter()
                            .find(|(rect, _)| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.overlay_selection = *index;
                            app.open_selected_chat();
                        } else if artifacts
                            .sidebar_new_chat
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.new_chat();
                        } else if artifacts
                            .sidebar_search
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.sidebar_search_focused = true;
                        } else if artifacts
                            .sidebar_settings
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.overlay_selection = 0;
                            app.overlay = Overlay::Settings;
                            app.credits_pending = true;
                        } else if artifacts
                            .checklist_region
                            .is_some_and(|rect| rect.contains((mouse.column, mouse.row).into()))
                        {
                            app.overlay_selection = 0;
                            app.task_editing = false;
                            app.overlay = Overlay::Tasks;
                        } else if let Some(region) = artifacts.code_regions.iter().find(|region| {
                            region.action.is_some()
                                && region.rect.contains((mouse.column, mouse.row).into())
                        }) {
                            app.open_code_actions(region.block_index);
                            if let Some(action) = region.action {
                                app.code_action_selection = action;
                                match action {
                                    0 => app.copy_selected_code(),
                                    1 => {
                                        app.code_save_path.clear();
                                        app.overlay = Overlay::CodeSavePath;
                                    }
                                    2 => app.overlay = Overlay::CodeRunConfirm,
                                    _ => {}
                                }
                            }
                        } else if let Some((index, _)) = artifacts
                            .conversation_text_rows
                            .iter()
                            .enumerate()
                            .find(|(_, row)| row.rect.contains((mouse.column, mouse.row).into()))
                        {
                            let column = display_column_in_row(
                                &artifacts.conversation_text_rows[index],
                                mouse.column,
                            );
                            select_conversation_text_at_click(
                                &mut app,
                                &artifacts.conversation_text_rows,
                                index,
                                column,
                                mouse.column,
                                mouse.row,
                            );
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        app.tick();
        while let Ok(message) = provider_rx.try_recv() {
            match message {
                ProviderEvent::CodexStatus(epoch, result) => {
                    if epoch != app.codex_auth_epoch {
                        continue;
                    }
                    match result {
                        Ok(status) => {
                            app.codex_connected = status.signed_in;
                            app.codex_status = status.label;
                            app.codex_limits = status.limits;
                            if status.signed_in {
                                crate::codex::fetch_models(provider_tx.clone());
                            } else {
                                app.models.retain(|m| !provider::is_codex(m));
                            }
                        }
                        Err(error) => {
                            app.codex_status = error;
                            app.codex_limits = Default::default();
                        }
                    }
                }
                ProviderEvent::CodexLogin(epoch, url) => {
                    if epoch == app.codex_auth_epoch {
                        app.codex_status = format!("Open to sign in: {url}");
                    }
                }
                ProviderEvent::CodexLimits(limits) => {
                    if app.codex_connected {
                        app.codex_limits = limits;
                    }
                }
                ProviderEvent::Reasoning(_) => {}
                ProviderEvent::Delta(text) => app.push_stream_text(text),
                ProviderEvent::WorkModeProposal(path) => app.push_work_mode_proposal(path),
                ProviderEvent::Done(usage, messages, reasoning) => {
                    app.finish_stream(usage, Some(messages), reasoning);
                    if app.recall_config.indexing_mode == crate::app::RecallIndexingMode::Background
                    {
                        app.recall_index_pending = true;
                    }
                    if !app.naming_pending && provider::should_generate_metadata(app.chat()) {
                        match secrets::get_openrouter_key() {
                            Ok(Some(key)) => {
                                app.naming_pending = true;
                                let model = if app.naming_model.is_empty() {
                                    app.chat().model.clone()
                                } else {
                                    app.naming_model.clone()
                                };
                                provider::generate_metadata(
                                    key,
                                    model,
                                    app.chat().clone(),
                                    provider_tx.clone(),
                                );
                            }
                            Ok(None) => {}
                            Err(error) => app.flash(error.to_string()),
                        }
                    }
                }
                ProviderEvent::Tool(activity) => app.push_stream_tool(activity),
                ProviderEvent::WorkTool(activity) => app.push_work_tool(activity),
                ProviderEvent::WorkPhaseFinished(elapsed_ms) => app.push_work_separator(elapsed_ms),
                ProviderEvent::WorkChanges(changes) => {
                    app.update_work_changes(app.active_chat_id(), changes)
                }
                ProviderEvent::ContextUsage(used, limit) => {
                    app.update_context_usage(app.active_chat_id(), used, limit)
                }
                ProviderEvent::GeneratedAttachment(attachment) => {
                    app.register_generated_attachment(app.active_chat_id(), attachment)
                }
                ProviderEvent::MediaGenerationStarted(id) => {
                    app.start_media_generation_for(app.active_chat_id(), id)
                }
                ProviderEvent::MediaGenerationFinished(id) => {
                    app.finish_media_generation_for(app.active_chat_id(), &id)
                }
                ProviderEvent::RateLimit(status) => app.rate_limit_status = Some(status),
                ProviderEvent::AgentActivity(status) => app.agent_activity = Some(status),
                ProviderEvent::Error(error) => app.fail_stream(error),
                ProviderEvent::Models(
                    provider,
                    models,
                    reasoning,
                    reasoning_modes,
                    mandatory,
                    vision,
                    tools,
                    contexts,
                    prices,
                ) => {
                    let codex = provider == provider::Provider::Codex;
                    if codex && !app.codex_connected {
                        continue;
                    }
                    app.models.retain(|m| provider::is_codex(m) != codex);
                    app.reasoning_models
                        .retain(|m| provider::is_codex(m) != codex);
                    app.model_reasoning_modes
                        .retain(|m, _| provider::is_codex(m) != codex);
                    app.mandatory_reasoning_models
                        .retain(|m| provider::is_codex(m) != codex);
                    app.vision_models.retain(|m| provider::is_codex(m) != codex);
                    app.tool_models.retain(|m| provider::is_codex(m) != codex);
                    app.model_context_windows
                        .retain(|m, _| provider::is_codex(m) != codex);
                    app.model_prices_per_million
                        .retain(|m, _| provider::is_codex(m) != codex);
                    app.models.extend(models);
                    app.models.sort();
                    app.models.dedup();
                    app.reasoning_models.extend(reasoning);
                    app.model_reasoning_modes.extend(reasoning_modes);
                    app.mandatory_reasoning_models.extend(mandatory);
                    app.vision_models.extend(vision);
                    app.tool_models.extend(tools);
                    app.model_context_windows.extend(contexts);
                    app.model_prices_per_million.extend(prices);
                }
                ProviderEvent::ImageModels(models) => {
                    app.models.extend(models.keys().cloned());
                    app.models.sort();
                    app.models.dedup();
                    app.image_models = models;
                }
                ProviderEvent::ModelError(error) => app.flash(error),
                ProviderEvent::Credits(remaining) => {
                    app.openrouter_credits_usd = Some(remaining);
                    app.openrouter_credits_error = None;
                }
                ProviderEvent::CreditsError(error) => {
                    app.openrouter_credits_usd = None;
                    app.openrouter_credits_error = Some(error);
                }
                ProviderEvent::Title(title, keywords) => {
                    app.chats[app.active_chat].title = title;
                    app.chats[app.active_chat].search_keywords = keywords;
                    app.chats[app.active_chat].metadata_message_count = app.chat().messages.len();
                    app.naming_pending = false;
                    app.dirty = true;
                }
                ProviderEvent::Metadata(chat_id, title, keywords, message_count, usage) => {
                    if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == chat_id) {
                        chat.title = title;
                        chat.search_keywords = keywords;
                        chat.metadata_message_count = message_count;
                        app.dirty = true;
                    }
                    app.add_auxiliary_usage(chat_id, usage);
                    app.naming_pending = false;
                }
                ProviderEvent::MetadataError(error) => {
                    app.naming_pending = false;
                    app.flash(error);
                }
                ProviderEvent::Ideas(chat_id, ideas, usage) => {
                    app.idea_pending_chats.remove(&chat_id);
                    if let Some(chat) = app.chats.iter_mut().find(|c| c.id == chat_id) {
                        chat.idea_suggestions = ideas;
                        chat.ideas_generated = true;
                        app.dirty = true;
                    }
                    app.add_auxiliary_usage(chat_id, usage);
                }
                ProviderEvent::MemoryProcessed(chat_id, usage) => {
                    app.add_auxiliary_usage(chat_id, usage);
                    if app.overlay == Overlay::Memories {
                        app.load_memories();
                    }
                }
                ProviderEvent::ContextCompacted(chat_id, summary, count) => {
                    if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == chat_id) {
                        chat.compacted_context = summary;
                        chat.compacted_message_count = count;
                        app.dirty = true;
                    }
                }
                ProviderEvent::Tasks(tasks) => {
                    app.chats[app.active_chat].tasks = tasks;
                    app.dirty = true;
                }
                ProviderEvent::RecallIndexed(chat_id, result) => {
                    app.recall_indexing = false;
                    if let Ok(Some(overview)) = crate::recall::overview(&app.chat().id.to_string())
                    {
                        app.chats[app.active_chat].cached_summary = Some(overview.summary);
                        app.chats[app.active_chat].summary_status =
                            crate::app::SummaryStatus::Fresh;
                        app.dirty = true;
                    }
                    app.recall_status = format!(
                        "Indexed {} new chunks · {} input / {} output tokens{}",
                        result.chunks_created,
                        result.prompt_tokens,
                        result.completion_tokens,
                        result
                            .cost
                            .map(|cost| format!(" · ${cost:.6}"))
                            .unwrap_or_default()
                    );
                    app.add_auxiliary_usage(
                        chat_id,
                        crate::app::Usage {
                            codex: result.codex,
                            prompt_tokens: result.prompt_tokens,
                            completion_tokens: result.completion_tokens,
                            total_tokens: result.prompt_tokens + result.completion_tokens,
                            cost: result.cost.unwrap_or(0.0),
                        },
                    );
                }
                ProviderEvent::RecallIndexError(error) => {
                    app.recall_indexing = false;
                    app.recall_status = format!("Indexing failed: {error}");
                }
                ProviderEvent::MemoryConfirmation {
                    description,
                    responder,
                } => {
                    app.memory_confirmation = Some(crate::app::MemoryConfirmation {
                        description,
                        responder,
                    });
                    app.overlay = Overlay::MemoryConfirm;
                }
                ProviderEvent::FilesystemConfirmation {
                    action,
                    path,
                    operation,
                    preview,
                    responder,
                } => {
                    app.filesystem_confirmation = Some(crate::app::FilesystemConfirmation {
                        action,
                        path,
                        operation,
                        preview,
                        responder,
                    });
                    app.overlay_selection = 0;
                    app.overlay = Overlay::FilesystemConfirm;
                }
                ProviderEvent::CommandConfirmation {
                    command,
                    cwd,
                    responder,
                } => {
                    app.command_confirmation = Some(crate::app::CommandConfirmation {
                        command,
                        cwd,
                        responder,
                    });
                    app.overlay_selection = 0;
                    app.overlay = Overlay::CommandConfirm;
                }
            }
        }
        if app.memory_enrichment_pending {
            app.memory_enrichment_pending = false;
            if let Some(preset_id) = app.chat().preset_id
                && !app.memory_model.trim().is_empty()
            {
                match provider::credential(&app.memory_model) {
                    Ok(Some(key)) => provider::enrich_memories(
                        key,
                        app.memory_model.clone(),
                        preset_id.to_string(),
                        app.active_chat_id(),
                        provider_tx.clone(),
                    ),
                    Ok(None) => {}
                    Err(error) => app.flash(error.to_string()),
                }
            }
        }
        while let Ok((chat_id, generation, message)) = request_rx.try_recv() {
            if request_generations.get(&chat_id) != Some(&generation) {
                continue;
            }
            let finished = handle_request_event(&mut app, chat_id, message, &provider_tx);
            if finished && active_request_id == Some(chat_id) {
                active_request_id = None;
                request_tasks.remove(&chat_id);
                request_generations.remove(&chat_id);
            }
        }
        if active_request_id.is_none()
            && let Some(chat_id) = app.chats.iter().find_map(|chat| {
                app.runtime(chat.id)
                    .is_some_and(|state| state.request_pending)
                    .then_some(chat.id)
            })
        {
            if let Some(state) = app.chat_runtime.get_mut(&chat_id) {
                state.request_pending = false;
                state.streaming_reasoning.clear();
            }
            if chat_id == app.active_chat_id() {
                app.request_pending = false;
            }
            let request_model_for_auth = app
                .runtime(chat_id)
                .and_then(|s| s.request_model_override.clone())
                .unwrap_or_else(|| {
                    app.chats
                        .iter()
                        .find(|c| c.id == chat_id)
                        .unwrap()
                        .model
                        .clone()
                });
            match provider::credential(&request_model_for_auth) {
                Ok(Some(key)) => {
                    let index = app
                        .chats
                        .iter()
                        .position(|chat| chat.id == chat_id)
                        .unwrap_or(0);
                    let chat = app.chats[index].clone();
                    let state = app.runtime(chat_id).cloned().unwrap_or_default();
                    let request_model = state
                        .request_model_override
                        .clone()
                        .unwrap_or_else(|| chat.model.clone());
                    app.chat_runtime
                        .entry(chat_id)
                        .or_default()
                        .request_model_override = Some(request_model.clone());
                    if chat_id == app.active_chat_id() {
                        app.request_model_override = Some(request_model.clone());
                    }
                    let image_api_key = secrets::get_openrouter_key().ok().flatten();
                    let image_model = app.image_model.clone();
                    let image_capabilities = app.image_models.get(&image_model).cloned();
                    let (chat_tx, mut chat_rx) = tokio::sync::mpsc::unbounded_channel();
                    let generation = Uuid::new_v4();
                    request_generations.insert(chat_id, generation);
                    let routed_tx = request_tx.clone();
                    tokio::spawn(async move {
                        while let Some(event) = chat_rx.recv().await {
                            if routed_tx.send((chat_id, generation, event)).is_err() {
                                break;
                            }
                        }
                    });
                    active_request_id = Some(chat_id);
                    let task = provider::stream_chat(
                        key,
                        request_model.clone(),
                        app.vision_models.contains(&request_model),
                        chat.system_prompt.clone(),
                        chat.api_messages.clone(),
                        chat.workspace_root
                            .clone()
                            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
                        chat.max_tool_rounds,
                        chat.memory_access,
                        chat.effective_filesystem_access(),
                        app.filesystem_write_allowed_chats.contains(&chat_id),
                        app.command_allowed_chats.contains(&chat_id),
                        chat.effective_computer_access(),
                        chat.work_mode,
                        chat.tasks.clone(),
                        chat.compacted_context.clone(),
                        chat.compacted_message_count,
                        app.recall_config.clone(),
                        app.search_config.clone(),
                        app.model_context_windows.get(&request_model).copied(),
                        chat_id.to_string(),
                        chat.preset_id.map(|id| id.to_string()),
                        image_api_key,
                        image_model,
                        image_capabilities,
                        app.memory_model.clone(),
                        chat.reasoning_mode,
                        app.language,
                        chat.web_search_enabled,
                        false,
                        chat_tx,
                    );
                    request_tasks.insert(chat_id, task);
                }
                Ok(None) => app.fail_stream_for(
                    chat_id,
                    "No OpenRouter API key. Add one in Settings → Provider.".into(),
                ),
                Err(error) => app.fail_stream_for(chat_id, error.to_string()),
            }
        }
        if app.cancel_pending {
            app.cancel_pending = false;
            let chat_id = app.active_chat_id();
            crate::computer::cancel_for_chat(&chat_id.to_string());
            request_generations.remove(&chat_id);
            if active_request_id == Some(chat_id) {
                if let Some(task) = request_tasks.remove(&chat_id) {
                    task.abort();
                }
                active_request_id = None;
                let reasoning = app
                    .runtime(chat_id)
                    .map(|s| s.streaming_reasoning.clone())
                    .unwrap_or_default();
                let usage = crate::app::Usage {
                    codex: provider::is_codex(&app.request_model()).then_some(Default::default()),
                    ..Default::default()
                };
                app.finish_stream_for(chat_id, usage, None, reasoning);
            } else if let Some(state) = app.chat_runtime.get_mut(&chat_id) {
                state.request_pending = false;
                state.pending_since = None;
            }
            app.clear_media_generation_for(chat_id);
            app.memory_confirmation = None;
            app.filesystem_confirmation = None;
            app.command_confirmation = None;
            app.overlay = Overlay::None;
            app.flash("Response stopped");
        }
        if app.models_pending {
            app.models_pending = false;
            if app.codex_connected {
                crate::codex::fetch_models(provider_tx.clone());
            }
            match secrets::get_openrouter_key() {
                Ok(Some(key)) => provider::fetch_models(key, provider_tx.clone()),
                Ok(None) => {}
                Err(error) => app.flash(error.to_string()),
            }
        }
        if app.credits_pending {
            app.credits_pending = false;
            if app.codex_connected {
                crate::codex::refresh(provider_tx.clone(), app.codex_auth_epoch);
            }
            match secrets::get_openrouter_key() {
                Ok(Some(key)) => {
                    app.openrouter_credits_error = None;
                    provider::fetch_credits(key, provider_tx.clone());
                }
                Ok(None) => {
                    app.openrouter_credits_usd = None;
                    app.openrouter_credits_error = None;
                }
                Err(error) => {
                    app.openrouter_credits_usd = None;
                    app.openrouter_credits_error = Some(error.to_string());
                }
            }
        }
        if app.recall_index_pending && !app.recall_indexing {
            app.recall_index_pending = false;
            match provider::credential(&app.recall_config.summarizer_model) {
                Ok(Some(key)) => {
                    app.recall_indexing = true;
                    app.recall_status = "Indexing conversation in the background…".into();
                    let chat = app.chat().clone();
                    let config = app.recall_config.clone();
                    let rebuild = std::mem::take(&mut app.recall_rebuild);
                    let tx = provider_tx.clone();
                    tokio::spawn(async move {
                        match crate::recall::index_chat(&key, &chat, &config, rebuild).await {
                            Ok(result) => {
                                let _ = tx.send(ProviderEvent::RecallIndexed(chat.id, result));
                            }
                            Err(error) => {
                                let _ = tx.send(ProviderEvent::RecallIndexError(error.to_string()));
                            }
                        }
                    });
                }
                Ok(None) => app.recall_status = "Add an OpenRouter key before indexing".into(),
                Err(error) => app.recall_status = format!("Could not read provider key: {error}"),
            }
        }
        if app.dirty
            && let Err(error) = app.save()
        {
            app.flash(format!("Could not save: {error}"));
            app.dirty = false;
        }
    }
    crate::computer::cancel_all();
    Ok(())
}

fn display_column_in_row(row: &crate::ui::SelectableTextRow, mouse_x: u16) -> usize {
    mouse_x
        .saturating_sub(row.rect.x)
        .min(row.text.width() as u16) as usize
}

fn slice_display(text: &str, start: usize, end: usize) -> String {
    let mut result = String::new();
    let mut column = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if column < end && column + width > start {
            result.push(ch);
        }
        column += width;
    }
    result
}

fn selected_display_text(
    rows: &[crate::ui::SelectableTextRow],
    a: (usize, usize),
    b: (usize, usize),
) -> String {
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    if end.0 >= rows.len() {
        return String::new();
    }
    rows[start.0..=end.0]
        .iter()
        .enumerate()
        .map(|(offset, entry)| {
            let row = start.0 + offset;
            let from = if row == start.0 { start.1 } else { 0 };
            let to = if row == end.0 {
                end.1
            } else {
                entry.text.width()
            };
            slice_display(&entry.text, from, to).trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn word_display_range(text: &str, column: usize) -> Option<(usize, usize)> {
    let mut chars = Vec::new();
    let mut offset = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        chars.push((offset, offset + width, ch));
        offset += width;
    }
    let index = chars
        .iter()
        .position(|(start, end, _)| *start <= column && column < *end)
        .or_else(|| {
            (column == offset)
                .then(|| chars.len().checked_sub(1))
                .flatten()
        })?;
    let word_char = |ch: char| ch.is_alphanumeric() || ch == '_';
    if !word_char(chars[index].2) {
        return None;
    }
    let mut first = index;
    while first > 0 && word_char(chars[first - 1].2) {
        first -= 1;
    }
    let mut last = index;
    while last + 1 < chars.len() && word_char(chars[last + 1].2) {
        last += 1;
    }
    Some((chars[first].0, chars[last].1))
}

fn select_conversation_text_at_click(
    app: &mut App,
    rows: &[crate::ui::SelectableTextRow],
    index: usize,
    column: usize,
    mouse_x: u16,
    mouse_y: u16,
) {
    let now = std::time::Instant::now();
    let clicks = app
        .text_last_click
        .map_or(1, |(last_index, x, y, at, count)| {
            if last_index == index
                && x.abs_diff(mouse_x) <= 1
                && y == mouse_y
                && now.duration_since(at) <= std::time::Duration::from_millis(500)
            {
                (count % 3) + 1
            } else {
                1
            }
        });
    app.text_last_click = Some((index, mouse_x, mouse_y, now, clicks));
    app.selected_text.clear();
    app.text_actions_position = None;
    app.text_selection_whole_message = None;
    app.text_selection_anchor = Some((index, column));
    app.text_selection_current = Some((index, column));
    app.text_selection_dragged = false;
    match clicks {
        2 => {
            if let Some((start, end)) = word_display_range(&rows[index].text, column) {
                app.text_selection_anchor = Some((index, start));
                app.text_selection_current = Some((index, end));
                app.text_selection_dragged = true;
                app.selected_text = selected_display_text(rows, (index, start), (index, end));
            }
        }
        3 => {
            let message_index = rows[index].message_index;
            if let Some(message) = app.chat().messages.get(message_index) {
                app.selected_text = message.body.clone();
                app.text_selection_whole_message = Some(message_index);
            }
        }
        _ => {}
    }
}

fn handle_request_event(
    app: &mut App,
    chat_id: Uuid,
    message: ProviderEvent,
    provider_tx: &tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
) -> bool {
    match message {
        ProviderEvent::Reasoning(text) => {
            app.chat_runtime
                .entry(chat_id)
                .or_default()
                .streaming_reasoning
                .push_str(&text);
        }
        ProviderEvent::CodexLimits(limits) => app.codex_limits = limits,
        ProviderEvent::CodexStatus(..) | ProviderEvent::CodexLogin(..) => {}
        ProviderEvent::Delta(text) => app.push_stream_text_for(chat_id, text),
        ProviderEvent::Tool(activity) => app.push_stream_tool_for(chat_id, activity),
        ProviderEvent::WorkTool(activity) => app.push_work_tool_for(chat_id, activity),
        ProviderEvent::WorkPhaseFinished(elapsed_ms) => {
            app.push_work_separator_for(chat_id, elapsed_ms)
        }
        ProviderEvent::WorkChanges(changes) => app.update_work_changes(chat_id, changes),
        ProviderEvent::ContextUsage(used, limit) => app.update_context_usage(chat_id, used, limit),
        ProviderEvent::WorkModeProposal(path) => app.push_work_mode_proposal_for(chat_id, path),
        ProviderEvent::GeneratedAttachment(attachment) => {
            app.register_generated_attachment(chat_id, attachment)
        }
        ProviderEvent::MediaGenerationStarted(id) => app.start_media_generation_for(chat_id, id),
        ProviderEvent::MediaGenerationFinished(id) => app.finish_media_generation_for(chat_id, &id),
        ProviderEvent::RateLimit(status) => {
            app.chat_runtime
                .entry(chat_id)
                .or_default()
                .rate_limit_status = Some(status.clone());
            if chat_id == app.active_chat_id() {
                app.rate_limit_status = Some(status);
            }
        }
        ProviderEvent::AgentActivity(status) => {
            app.chat_runtime.entry(chat_id).or_default().agent_activity = Some(status.clone());
            if chat_id == app.active_chat_id() {
                app.agent_activity = Some(status);
            }
        }
        ProviderEvent::Done(usage, messages, reasoning) => {
            let completed_work = app
                .chats
                .iter()
                .find(|chat| chat.id == chat_id && chat.work_mode)
                .map(|chat| chat.title.clone());
            app.finish_stream_for(chat_id, usage, Some(messages), reasoning);
            if let Some(chat) = app.chats.iter().find(|chat| chat.id == chat_id).cloned()
                && chat.memory_access == crate::app::MemoryAccess::High
                && !app.memory_model.trim().is_empty()
                && let Some(preset_id) = chat.preset_id
                && let Ok(Some(key)) = provider::credential(&app.memory_model)
            {
                provider::extract_memories(
                    key,
                    app.memory_model.clone(),
                    chat.clone(),
                    chat.workspace_root
                        .clone()
                        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
                    preset_id.to_string(),
                    provider_tx.clone(),
                );
            }
            if let Some(title) = completed_work {
                let label = if title.trim().is_empty() {
                    "Work conversation"
                } else {
                    title.trim()
                };
                crate::notification::send(
                    "RECA · Work complete",
                    format!("{label} has finished responding."),
                );
            }
            if app.recall_config.indexing_mode == crate::app::RecallIndexingMode::Background
                && chat_id == app.active_chat_id()
            {
                app.recall_index_pending = true;
            }
            if !app.naming_pending
                && let Some(chat) = app.chats.iter().find(|chat| chat.id == chat_id)
                && provider::should_generate_metadata(chat)
                && let Ok(Some(key)) = provider::credential(if app.naming_model.is_empty() {
                    &chat.model
                } else {
                    &app.naming_model
                })
            {
                app.naming_pending = true;
                let model = if app.naming_model.is_empty() {
                    chat.model.clone()
                } else {
                    app.naming_model.clone()
                };
                provider::generate_metadata(key, model, chat.clone(), provider_tx.clone());
            }
            return true;
        }
        ProviderEvent::Error(error) => {
            let failed_work = app
                .chats
                .iter()
                .find(|chat| chat.id == chat_id && chat.work_mode)
                .map(|chat| chat.title.clone());
            app.fail_stream_for(chat_id, error);
            if let Some(title) = failed_work {
                let label = if title.trim().is_empty() {
                    "Work conversation"
                } else {
                    title.trim()
                };
                crate::notification::send(
                    "RECA · Work stopped",
                    format!("{label} finished with an error."),
                );
            }
            return true;
        }
        ProviderEvent::Title(title, keywords) => {
            if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == chat_id) {
                chat.title = title;
                chat.search_keywords = keywords;
                chat.metadata_message_count = chat.messages.len();
                app.dirty = true;
            }
        }
        ProviderEvent::Tasks(tasks) => {
            if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == chat_id) {
                chat.tasks = tasks;
                app.dirty = true;
            }
        }
        ProviderEvent::ContextCompacted(id, summary, count) => {
            if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == id) {
                chat.compacted_context = summary;
                chat.compacted_message_count = count;
                app.dirty = true;
            }
        }
        ProviderEvent::MemoryConfirmation {
            description,
            responder,
        } => {
            app.memory_confirmation = Some(crate::app::MemoryConfirmation {
                description,
                responder,
            });
            app.overlay = Overlay::MemoryConfirm;
        }
        ProviderEvent::FilesystemConfirmation {
            action,
            path,
            operation,
            preview,
            responder,
        } => {
            app.filesystem_confirmation = Some(crate::app::FilesystemConfirmation {
                action,
                path,
                operation,
                preview,
                responder,
            });
            app.overlay_selection = 0;
            app.overlay = Overlay::FilesystemConfirm;
        }
        ProviderEvent::CommandConfirmation {
            command,
            cwd,
            responder,
        } => {
            app.command_confirmation = Some(crate::app::CommandConfirmation {
                command,
                cwd,
                responder,
            });
            app.overlay_selection = 0;
            app.overlay = Overlay::CommandConfirm;
        }
        ProviderEvent::Metadata(..)
        | ProviderEvent::MetadataError(..)
        | ProviderEvent::Models(..)
        | ProviderEvent::ImageModels(..)
        | ProviderEvent::ModelError(..)
        | ProviderEvent::Credits(..)
        | ProviderEvent::CreditsError(..)
        | ProviderEvent::RecallIndexed(..)
        | ProviderEvent::RecallIndexError(..) => {}
        ProviderEvent::Ideas(..) | ProviderEvent::MemoryProcessed(..) => {}
    }
    false
}

fn handle_key(app: &mut App, key: KeyEvent) {
    // Esc is the unconditional safety stop for active computer control, even
    // when a confirmation or another overlay currently owns keyboard focus.
    if key.code == KeyCode::Esc {
        crate::computer::cancel_for_chat(&app.active_chat_id().to_string());
    }
    if app.overlay != Overlay::None {
        handle_overlay(app, key);
        return;
    }
    let has_ideas = app.overlay == Overlay::None
        && app.chat().messages.is_empty()
        && app.input.is_empty()
        && !app.chat().idea_suggestions.is_empty();
    if has_ideas
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Up | KeyCode::Down)
    {
        app.idea_drawer_focused = !app.idea_drawer_focused;
        return;
    }
    if has_ideas && app.idea_drawer_focused {
        if key.code == KeyCode::Up {
            app.idea_selection = app.idea_selection.saturating_sub(1);
            return;
        }
        if key.code == KeyCode::Down {
            app.idea_selection =
                (app.idea_selection + 1).min(app.chat().idea_suggestions.len() - 1);
            return;
        }
        if key.code == KeyCode::Enter {
            let idea = app.chat().idea_suggestions[app
                .idea_selection
                .min(app.chat().idea_suggestions.len() - 1)]
            .clone();
            app.input = idea.prompt.chars().collect();
            app.cursor = app.input.len();
            app.idea_drawer_focused = false;
            return;
        }
    }
    if app.sidebar_search_focused {
        match key.code {
            KeyCode::Esc => {
                app.sidebar_search_focused = false;
                app.sidebar_focused = true;
            }
            KeyCode::Enter => {
                app.sidebar_search_focused = false;
                app.sidebar_focused = true;
            }
            KeyCode::Backspace => {
                app.conversation_query.pop();
                app.sidebar_selection = 0;
            }
            KeyCode::Delete => {
                app.conversation_query.clear();
                app.sidebar_selection = 0;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.conversation_query.push(c);
                app.sidebar_selection = 0;
            }
            _ => {}
        }
        if !matches!(key.code, KeyCode::Tab) {
            return;
        }
    }
    if app.sidebar_focused {
        let filtered = app.filtered_chat_indices();
        match key.code {
            KeyCode::Char('/') => {
                app.sidebar_search_focused = true;
                app.conversation_query.clear();
                app.sidebar_selection = 0;
                return;
            }
            KeyCode::Up => {
                app.sidebar_selection = app.sidebar_selection.saturating_sub(1);
                return;
            }
            KeyCode::Down => {
                app.sidebar_selection =
                    (app.sidebar_selection + 1).min(filtered.len().saturating_sub(1));
                return;
            }
            KeyCode::Enter => {
                if let Some(index) = filtered.get(app.sidebar_selection).copied() {
                    app.overlay_selection = index;
                    app.open_selected_chat();
                    app.sidebar_focused = false;
                }
                return;
            }
            KeyCode::Esc => {
                app.sidebar_focused = false;
                return;
            }
            _ => {}
        }
    }
    if key.code == KeyCode::Char('c')
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !app.selected_text.is_empty()
    {
        copy_selected_text(app);
        return;
    }
    if dispatch_global_action(app, key) {
        return;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match (key.code, ctrl, alt) {
        (KeyCode::Backspace, true, _) => app.delete_word_backwards(),
        (KeyCode::Backspace, _, _) => app.backspace(),
        (KeyCode::Delete, _, _) => app.delete(),
        (KeyCode::Left, _, _) => app.move_horizontal(false, ctrl, shift),
        (KeyCode::Right, _, _) => app.move_horizontal(true, ctrl, shift),
        (KeyCode::Home, _, _) if shift => {
            let old = app.cursor;
            let anchor = app.selection_anchor.unwrap_or(old);
            app.move_home();
            app.selection_anchor = (app.cursor != anchor).then_some(anchor);
        }
        (KeyCode::Home, _, _) => app.move_home(),
        (KeyCode::End, _, _) if shift => {
            let old = app.cursor;
            let anchor = app.selection_anchor.unwrap_or(old);
            app.move_end();
            app.selection_anchor = (app.cursor != anchor).then_some(anchor);
        }
        (KeyCode::End, _, _) => app.move_end(),
        (KeyCode::PageUp, _, _) => app.scroll_conversation_up(8),
        (KeyCode::PageDown, _, _) => app.scroll_conversation_down(8),
        (KeyCode::Up, true, _) => app.scroll_conversation_up(2),
        (KeyCode::Down, true, _) => app.scroll_conversation_down(2),
        (KeyCode::Up, _, _) => app.move_vertical(false, shift),
        (KeyCode::Down, _, _) => app.move_vertical(true, shift),
        (KeyCode::Char(c), false, false) => app.insert(c),
        _ => {}
    }
}

fn copy_selected_text(app: &mut App) {
    match arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(app.selected_text.clone()))
    {
        Ok(()) => app.flash("Selected text copied"),
        Err(error) => app.flash(format!("Could not copy selection: {error}")),
    }
}

fn apply_text_action(app: &mut App) {
    if app.overlay_selection == 0 {
        copy_selected_text(app);
    } else {
        let quoted = app
            .selected_text
            .lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        if !app.input.is_empty() {
            app.input.push('\n')
        }
        app.input.extend(quoted.chars());
        app.cursor = app.input.len();
    }
    app.overlay = Overlay::None;
    app.text_selection_anchor = None;
    app.text_selection_current = None;
    app.text_selection_whole_message = None;
    app.text_last_click = None;
    app.text_actions_position = None;
    app.selected_text.clear();
}

fn run_conversation_action(app: &mut App, choice: usize) {
    let Some(target) = app.conversation_actions_target.take() else {
        app.overlay = Overlay::None;
        return;
    };
    app.conversation_actions_position = None;
    match choice {
        0 => {
            app.overlay_selection = target;
            app.begin_rename();
        }
        1 => {
            app.overlay_selection = target;
            app.delete_selected_chat();
            app.overlay = Overlay::None;
        }
        2 => {
            app.chats[target].favorite = !app.chats[target].favorite;
            app.dirty = true;
            app.overlay = Overlay::None;
        }
        3 => {
            if app.is_chat_thinking(app.chats[target].id) {
                app.flash("Wait for this conversation to finish before compressing it");
            } else {
                app.overlay_selection = target;
                app.open_selected_chat();
                app.recall_rebuild = true;
                app.recall_index_pending = true;
                app.overlay = Overlay::None;
            }
        }
        _ => app.overlay = Overlay::None,
    }
}

fn open_quick_model_picker(app: &mut App) {
    if app.is_thinking() {
        crate::computer::cancel_for_chat(&app.active_chat_id().to_string());
        app.cancel_pending = true;
    } else {
        app.model_query.clear();
        app.model_picker_target = ModelPickerTarget::QuickChat;
        app.overlay_selection = app
            .models
            .iter()
            .filter(|model| app.tool_models.contains(*model))
            .position(|model| model == &app.chat().model)
            .unwrap_or(0);
        app.overlay = Overlay::Models;
    }
}

fn dispatch_global_action(app: &mut App, key: KeyEvent) -> bool {
    // F12 is deliberately permanent: it is the recovery route when a user has
    // rebound or forgotten every shortcut needed to reach this editor.
    if key.code == KeyCode::F(12) {
        app.keybind_draft = app.keybinds.clone();
        app.overlay_selection = 0;
        app.overlay = Overlay::Keybinds;
        return true;
    }
    let Some(action) = app.keybinds.action_for(key) else {
        return false;
    };
    match action {
        Action::NewConversation => {
            app.new_chat();
        }
        Action::ConversationPicker => {
            app.sidebar_open = !app.sidebar_open;
            app.sidebar_search_focused = false;
            app.sidebar_focused = !app.sidebar_open;
            app.sidebar_selection = app
                .filtered_chat_indices()
                .iter()
                .position(|index| *index == app.active_chat)
                .unwrap_or(0);
        }
        Action::PreviousConversation => app.switch_relative_conversation(false),
        Action::NextConversation => app.switch_relative_conversation(true),
        Action::Settings => {
            app.overlay = Overlay::Settings;
            app.credits_pending = true;
        }
        Action::ModelPicker => open_quick_model_picker(app),
        Action::PresetPicker => {
            if app.is_thinking() {
                app.flash(
                    "Wait for or cancel this conversation's response before changing presets",
                );
            } else {
                app.preset_query.clear();
                app.overlay_selection = 0;
                app.overlay = Overlay::QuickPreset;
            }
        }
        Action::ToggleTools => {
            if app.chat().work_mode {
                app.theme_config.work_activity_panel = !app.theme_config.work_activity_panel;
                app.appearance_draft.work_activity_panel = app.theme_config.work_activity_panel;
                app.dirty = true;
            } else {
                app.flash("Work activity is only available in Work mode");
            }
        }
        Action::CycleReasoning => {
            let model = app.chat().model.clone();
            if !app.reasoning_models.contains(&model) {
                app.flash("Reasoning is unavailable for this model");
            } else {
                app.open_select(crate::app::SelectKind::ReasoningLevel, Overlay::None, 0);
            }
        }
        Action::ToggleReasoning => {
            let value = !app.chat().reasoning_visible;
            app.chats[app.active_chat].reasoning_visible = value;
            app.dirty = true;
        }
        Action::ToggleSearch => {
            let value = !app.chat().web_search_enabled;
            app.chats[app.active_chat].web_search_enabled = value;
            app.dirty = true;
        }
        Action::ToggleWorkMode => app.toggle_work_mode(),
        Action::LegacyStudyShortcut => {}
        Action::ToggleChecklist => {
            if app.chat().work_mode {
                let collapsed = !app.chat().checklist_collapsed;
                app.chats[app.active_chat].checklist_collapsed = collapsed;
                app.dirty = true;
            }
        }
        Action::ManageChecklist => {
            if app.chat().work_mode {
                app.overlay_selection = 0;
                app.task_editing = false;
                app.overlay = Overlay::Tasks;
            }
        }
        Action::AttachFile => {
            if app.is_thinking() {
                app.flash("Wait for or cancel this conversation's response before attaching files");
            } else {
                app.attachment_path_input.clear();
                app.overlay = Overlay::AttachmentPath;
            }
        }
        Action::PasteImage => {
            if app.is_thinking() {
                app.flash(
                    "Wait for or cancel this conversation's response before pasting an image",
                );
            } else {
                app.paste_clipboard_image();
            }
        }
        Action::RemoveAttachment => {
            if !app.pending_attachments.is_empty() {
                app.remove_last_attachment();
            }
        }
        Action::JumpToBottom => app.jump_to_bottom(),
        Action::CancelGeneration => {
            if app.is_thinking() {
                crate::computer::cancel_for_chat(&app.active_chat_id().to_string());
                app.cancel_pending = true;
            } else {
                app.cancel_message_edit();
            }
        }
        Action::SubmitMessage => app.submit(),
        Action::InsertNewline => app.insert('\n'),
        Action::CopyCode => app.open_code_actions(0),
        Action::CloseBack => app.cancel_message_edit(),
        Action::Retry => app.retry(),
        Action::EditMessage => app.edit_failed_message(),
        Action::Help => app.overlay = Overlay::Help,
        Action::Quit => app.should_quit = true,
    }
    true
}

fn handle_paste(app: &mut App, text: &str) {
    match app.overlay {
        Overlay::SearchSettings if app.search_editing => {
            if app.search_field == 1 {
                app.secret_input.extend(
                    text.trim()
                        .chars()
                        .take(4096usize.saturating_sub(app.secret_input.len())),
                );
            } else {
                app.search_input.extend(
                    text.trim()
                        .chars()
                        .take(4096usize.saturating_sub(app.search_input.len())),
                );
            }
        }
        Overlay::ApiKey => app.secret_input.extend(text.trim().chars()),
        Overlay::AttachmentPath => app.attachment_path_input.extend(text.trim().chars()),
        Overlay::WorkspacePath => app.workspace_path_input.extend(text.trim().chars()),
        Overlay::Tasks if app.task_editing => app.task_input.extend(text.trim().chars()),
        Overlay::CodeSavePath => app.code_save_path.extend(text.trim().chars()),
        Overlay::Rename => app
            .rename_input
            .extend(text.chars().filter(|c| *c != '\n' && *c != '\r')),
        Overlay::Models => {
            app.model_query
                .extend(text.chars().filter(|c| *c != '\n' && *c != '\r'));
            app.overlay_selection = 0;
        }
        Overlay::QuickPreset => {
            app.preset_query
                .extend(text.chars().filter(|c| *c != '\n' && *c != '\r'));
            app.overlay_selection = 0;
        }
        Overlay::PresetEdit if app.preset_editing => match app.preset_field {
            0 => app.preset_draft.name.push_str(text.trim()),
            1 => app.preset_draft.model.push_str(text.trim()),
            2 => text
                .chars()
                .for_each(|character| app.preset_prompt_insert(character)),
            3 => {
                if let Ok(value) = text.trim().parse::<u8>() {
                    app.preset_draft.max_tool_rounds = value.clamp(1, 32);
                }
            }
            4 => app.memory_keywords_input.push_str(text),
            7 => app.preset_draft.icon.push_str(text.trim()),
            _ => {}
        },
        Overlay::Memories => {
            app.memory_query_insert_text(text);
        }
        Overlay::MemoryEdit if app.memory_editing => match app.memory_field {
            0 => {
                app.memory_draft.generated.emoji.push_str(text.trim());
                app.memory_generated_changed = true;
            }
            1 => {
                app.memory_draft.generated.short_title.push_str(text.trim());
                app.memory_generated_changed = true;
            }
            2 => app.memory_draft.content.push_str(text),
            5 => {
                if let Ok(v) = text.trim().parse() {
                    app.memory_draft.importance = v
                }
            }
            6 => app.memory_keywords_input.push_str(text),
            _ => {}
        },
        Overlay::Recall if app.recall_editing && app.recall_field == 0 => {
            app.recall_draft.summarizer_model.push_str(text.trim())
        }
        Overlay::Appearance => {
            let value = text.trim().to_ascii_uppercase();
            if app.appearance_draft.theme.is_custom() && value.len() <= 7 {
                if let Some(index) = app
                    .overlay_selection
                    .checked_sub(1)
                    .filter(|i| *i < crate::theme::COLOR_NAMES.len())
                {
                    app.appearance_draft.set(index, value);
                }
            }
        }
        Overlay::None => {
            for c in text.chars() {
                app.insert(c);
            }
        }
        _ => {}
    }
}

fn handle_overlay(app: &mut App, key: KeyEvent) {
    if app.overlay == Overlay::Keybinds || app.overlay == Overlay::KeybindConflict {
        handle_keybinds(app, key);
        return;
    }
    if app.overlay == Overlay::Select {
        handle_select(app, key);
        return;
    }
    let close = app.keybinds.matches(Action::CloseBack, key);
    let submit = app.keybinds.matches(Action::SubmitMessage, key);
    if key.code == KeyCode::Esc && !close {
        return;
    }
    let key = if close {
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
    } else if submit {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    } else {
        key
    };
    if app.overlay == Overlay::WorkToolDetail {
        match key.code {
            KeyCode::Esc => app.close_work_tool_detail(),
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                app.work_tool_detail_section = 1 - app.work_tool_detail_section.min(1)
            }
            KeyCode::Up => {
                if app.work_tool_detail_section == 0 {
                    app.work_tool_call_scroll = app.work_tool_call_scroll.saturating_sub(1);
                } else {
                    app.work_tool_result_scroll = app.work_tool_result_scroll.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                if app.work_tool_detail_section == 0 {
                    app.work_tool_call_scroll = app.work_tool_call_scroll.saturating_add(1);
                } else {
                    app.work_tool_result_scroll = app.work_tool_result_scroll.saturating_add(1);
                }
            }
            KeyCode::PageUp => {
                if app.work_tool_detail_section == 0 {
                    app.work_tool_call_scroll = app.work_tool_call_scroll.saturating_sub(6);
                } else {
                    app.work_tool_result_scroll = app.work_tool_result_scroll.saturating_sub(6);
                }
            }
            KeyCode::PageDown => {
                if app.work_tool_detail_section == 0 {
                    app.work_tool_call_scroll = app.work_tool_call_scroll.saturating_add(6);
                } else {
                    app.work_tool_result_scroll = app.work_tool_result_scroll.saturating_add(6);
                }
            }
            KeyCode::Home => {
                if app.work_tool_detail_section == 0 {
                    app.work_tool_call_scroll = 0;
                } else {
                    app.work_tool_result_scroll = 0;
                }
            }
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::CodeActions {
        handle_code_actions(app, key);
        return;
    }
    if app.overlay == Overlay::CodeSavePath {
        match key.code {
            KeyCode::Esc => app.overlay = Overlay::CodeActions,
            KeyCode::Enter => app.save_selected_code(),
            KeyCode::Backspace => {
                app.code_save_path.pop();
            }
            KeyCode::Char(c) => app.code_save_path.push(c),
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::CodeRunConfirm {
        match key.code {
            KeyCode::Enter | KeyCode::Char('y') => app.run_selected_code(),
            KeyCode::Esc | KeyCode::Char('n') => app.overlay = Overlay::CodeActions,
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::CodeRunOutput {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => app.overlay = Overlay::None,
            KeyCode::Up | KeyCode::PageUp => {
                app.code_run_output_scroll = app.code_run_output_scroll.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::PageDown => {
                app.code_run_output_scroll = app.code_run_output_scroll.saturating_add(1)
            }
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::Appearance {
        handle_appearance(app, key);
        return;
    }
    if app.overlay == Overlay::Rename {
        handle_rename(app, key);
        return;
    }
    if app.overlay == Overlay::ApiKey {
        handle_api_key(app, key);
        return;
    }
    if app.overlay == Overlay::Models {
        handle_models(app, key);
        return;
    }
    if app.overlay == Overlay::ModelSettings {
        handle_model_settings(app, key);
        return;
    }
    if app.overlay == Overlay::Preferences {
        handle_preferences(app, key);
        return;
    }
    if app.overlay == Overlay::SearchSettings {
        handle_search_settings(app, key);
        return;
    }
    if app.overlay == Overlay::ConversationActions {
        match key.code {
            KeyCode::Esc => {
                app.overlay = Overlay::None;
            }
            KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
            KeyCode::Down => app.overlay_selection = (app.overlay_selection + 1).min(3),
            KeyCode::Enter => run_conversation_action(app, app.overlay_selection),
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::TextActions {
        match key.code {
            KeyCode::Esc => {
                app.overlay = Overlay::None;
                app.text_selection_anchor = None;
                app.text_selection_current = None;
                app.text_selection_whole_message = None;
                app.text_last_click = None;
                app.selected_text.clear();
            }
            KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
            KeyCode::Down => app.overlay_selection = (app.overlay_selection + 1).min(1),
            KeyCode::Enter => apply_text_action(app),
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::AttachmentPath {
        handle_attachment_path(app, key);
        return;
    }
    if app.overlay == Overlay::WorkspacePath {
        match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Enter => app.enable_work_mode_with_path(),
            KeyCode::Backspace => {
                app.workspace_path_input.pop();
            }
            KeyCode::Delete => app.workspace_path_input.clear(),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.workspace_path_input.push(c)
            }
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::Tasks {
        handle_tasks(app, key);
        return;
    }
    if app.overlay == Overlay::QuickPreset {
        handle_quick_preset(app, key);
        return;
    }
    if app.overlay == Overlay::Presets {
        handle_presets(app, key);
        return;
    }
    if app.overlay == Overlay::PresetEdit {
        handle_preset_edit(app, key);
        return;
    }
    if app.overlay == Overlay::Memories {
        handle_memories(app, key);
        return;
    }
    if app.overlay == Overlay::MemoryEdit {
        handle_memory_edit(app, key);
        return;
    }
    if app.overlay == Overlay::MemoryDeleteConfirm {
        match key.code {
            KeyCode::Enter | KeyCode::Char('y') => app.delete_editing_memory(),
            KeyCode::Esc | KeyCode::Char('n') => app.overlay = Overlay::MemoryEdit,
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::Recall {
        handle_recall(app, key);
        return;
    }
    if app.overlay == Overlay::MemoryConfirm {
        let allowed = matches!(key.code, KeyCode::Char('y') | KeyCode::Enter);
        if allowed || matches!(key.code, KeyCode::Char('n') | KeyCode::Esc) {
            if let Some(confirm) = app.memory_confirmation.take() {
                let _ = confirm.responder.send(allowed);
            }
            app.overlay = Overlay::None;
        }
        return;
    }
    if app.overlay == Overlay::FilesystemConfirm {
        use crate::app::ConfirmationChoice;
        match key.code {
            KeyCode::Left | KeyCode::Up => {
                app.overlay_selection = app.overlay_selection.saturating_sub(1)
            }
            KeyCode::Right | KeyCode::Down | KeyCode::Tab => {
                app.overlay_selection = (app.overlay_selection + 1).min(2)
            }
            KeyCode::BackTab => app.overlay_selection = app.overlay_selection.saturating_sub(1),
            KeyCode::Char('o') => {
                finish_filesystem_confirmation(app, ConfirmationChoice::AllowOnce)
            }
            KeyCode::Char('c') => {
                finish_filesystem_confirmation(app, ConfirmationChoice::AllowChat)
            }
            KeyCode::Char('d') | KeyCode::Esc => {
                finish_filesystem_confirmation(app, ConfirmationChoice::Deny)
            }
            KeyCode::Enter => {
                let choice = match app.overlay_selection {
                    0 => ConfirmationChoice::AllowOnce,
                    1 => ConfirmationChoice::AllowChat,
                    _ => ConfirmationChoice::Deny,
                };
                finish_filesystem_confirmation(app, choice);
            }
            _ => {}
        }
        return;
    }
    if app.overlay == Overlay::CommandConfirm {
        use crate::app::ConfirmationChoice;
        match key.code {
            KeyCode::Left | KeyCode::Up => {
                app.overlay_selection = app.overlay_selection.saturating_sub(1)
            }
            KeyCode::Right | KeyCode::Down | KeyCode::Tab => {
                app.overlay_selection = (app.overlay_selection + 1).min(2)
            }
            KeyCode::BackTab => app.overlay_selection = app.overlay_selection.saturating_sub(1),
            KeyCode::Char('o') => finish_command_confirmation(app, ConfirmationChoice::AllowOnce),
            KeyCode::Char('s') => finish_command_confirmation(app, ConfirmationChoice::AllowChat),
            KeyCode::Char('d') | KeyCode::Esc => {
                finish_command_confirmation(app, ConfirmationChoice::Deny)
            }
            KeyCode::Enter => {
                let choice = match app.overlay_selection {
                    0 => ConfirmationChoice::AllowOnce,
                    1 => ConfirmationChoice::AllowChat,
                    _ => ConfirmationChoice::Deny,
                };
                finish_command_confirmation(app, choice);
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.should_quit = true
        }
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down if app.overlay == Overlay::Chats => {
            app.overlay_selection =
                (app.overlay_selection + 1).min(app.filtered_chat_indices().len().saturating_sub(1))
        }
        KeyCode::Down if app.overlay == Overlay::Settings => {
            app.overlay_selection = (app.overlay_selection + 1).min(5)
        }
        KeyCode::Enter if app.overlay == Overlay::Chats => {
            if let Some(index) = app
                .filtered_chat_indices()
                .get(app.overlay_selection)
                .copied()
            {
                app.overlay_selection = index;
                app.open_selected_chat();
            }
        }
        KeyCode::Char('c')
            if app.overlay == Overlay::Chats && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            app.conversation_filter = if app.conversation_filter == ConversationFilter::Chat {
                ConversationFilter::All
            } else {
                ConversationFilter::Chat
            };
            app.overlay_selection = 0;
        }
        KeyCode::Char('w')
            if app.overlay == Overlay::Chats && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            app.conversation_filter = if app.conversation_filter == ConversationFilter::Work {
                ConversationFilter::All
            } else {
                ConversationFilter::Work
            };
            app.overlay_selection = 0;
        }
        KeyCode::Char('d')
            if app.overlay == Overlay::Chats && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            if let Some(index) = app
                .filtered_chat_indices()
                .get(app.overlay_selection)
                .copied()
            {
                if app.is_chat_thinking(app.chats[index].id) {
                    app.flash("Cancel that conversation's response before deleting it");
                    return;
                }
                app.overlay_selection = index;
                app.delete_selected_chat();
                app.conversation_query.clear();
            }
        }
        KeyCode::Char('r')
            if app.overlay == Overlay::Chats && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            if let Some(index) = app
                .filtered_chat_indices()
                .get(app.overlay_selection)
                .copied()
            {
                app.overlay_selection = index;
                app.begin_rename();
            }
        }
        KeyCode::Backspace if app.overlay == Overlay::Chats => {
            app.conversation_query.pop();
            app.overlay_selection = 0;
        }
        KeyCode::Char(c)
            if app.overlay == Overlay::Chats && !key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            app.conversation_query.push(c);
            app.overlay_selection = 0;
        }
        KeyCode::Enter if app.overlay == Overlay::Settings => {
            open_settings_category(app, app.overlay_selection)
        }
        _ => {}
    }
}

fn open_settings_category(app: &mut App, index: usize) {
    app.overlay_selection = 0;
    match index {
        0 => {
            app.secret_input.clear();
            app.overlay = Overlay::ApiKey;
        }
        1 => app.overlay = Overlay::ModelSettings,
        2 => {
            app.appearance_draft = app.theme_config.clone();
            app.overlay = Overlay::Appearance;
        }
        3 => app.overlay = Overlay::Preferences,
        4 => app.overlay = Overlay::Presets,
        5 => {
            app.memory_query.clear();
            app.memory_query_cursor = 0;
            app.memory_query_selection_anchor = None;
            app.memory_list_offset = 0;
            app.load_memories();
            app.select_memory(0, true);
            app.overlay = Overlay::Memories;
        }
        _ => app.overlay = Overlay::Settings,
    }
}

fn handle_preferences(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::Settings;
            app.overlay_selection = 3;
        }
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down => app.overlay_selection = (app.overlay_selection + 1).min(5),
        KeyCode::Enter if app.overlay_selection == 0 => {
            app.new_chat_on_startup = !app.new_chat_on_startup;
            app.dirty = true;
        }
        KeyCode::Enter if app.overlay_selection == 1 => {
            app.new_chat_suggestions = !app.new_chat_suggestions;
            app.dirty = true;
        }
        KeyCode::Enter if app.overlay_selection == 2 => {
            app.open_select(crate::app::SelectKind::Language, Overlay::Preferences, 2)
        }
        KeyCode::Enter if app.overlay_selection == 3 => {
            app.search_draft = app.search_config.clone();
            app.search_field = 0;
            app.search_editing = false;
            app.search_input.clear();
            app.secret_input.fill('\0');
            app.secret_input.clear();
            app.overlay = Overlay::SearchSettings;
        }
        KeyCode::Enter if app.overlay_selection == 4 => {
            app.recall_draft = app.recall_config.clone();
            app.recall_field = 0;
            app.recall_editing = false;
            app.overlay = Overlay::Recall;
        }
        KeyCode::Enter if app.overlay_selection == 5 => {
            app.keybind_draft = app.keybinds.clone();
            app.keybind_capture = false;
            app.overlay_selection = 0;
            app.overlay = Overlay::Keybinds;
        }
        _ => {}
    }
}

fn handle_select(app: &mut App, key: KeyEvent) {
    let Some(state) = app.select.as_ref() else {
        app.overlay = Overlay::None;
        return;
    };
    let len = app.select_options(state.kind).len();
    match key.code {
        KeyCode::Esc => app.close_select(false),
        KeyCode::Up => {
            let selected = state.selected.saturating_sub(1);
            app.select.as_mut().unwrap().selected = selected;
            app.overlay_selection = selected;
        }
        KeyCode::Down => {
            let selected = (state.selected + 1).min(len.saturating_sub(1));
            app.select.as_mut().unwrap().selected = selected;
            app.overlay_selection = selected;
        }
        KeyCode::Home => {
            app.select.as_mut().unwrap().selected = 0;
            app.overlay_selection = 0;
        }
        KeyCode::End => {
            let selected = len.saturating_sub(1);
            app.select.as_mut().unwrap().selected = selected;
            app.overlay_selection = selected;
        }
        KeyCode::Enter | KeyCode::Char(' ') => app.close_select(true),
        _ => {}
    }
}

fn handle_keybinds(app: &mut App, key: KeyEvent) {
    if app.overlay == Overlay::KeybindConflict {
        match key.code {
            KeyCode::Enter | KeyCode::Char('y') => {
                if let Some(conflict) = app.keybind_conflict.take() {
                    let old = app.keybind_draft.binding(conflict.action).clone();
                    app.keybind_draft.set(conflict.existing, old);
                    app.keybind_draft.set(conflict.action, conflict.binding);
                }
                app.overlay = Overlay::Keybinds;
            }
            KeyCode::Esc | KeyCode::Char('n') => {
                app.keybind_conflict = None;
                app.overlay = Overlay::Keybinds;
            }
            _ => {}
        }
        return;
    }
    let action = crate::keybind::Action::ALL[app
        .overlay_selection
        .min(crate::keybind::Action::ALL.len() - 1)];
    if app.keybind_capture {
        if key.code == KeyCode::Esc {
            app.keybind_capture = false;
            return;
        }
        if let Some(binding) = crate::keybind::Binding::from_event(key) {
            if let Some(existing) = app.keybind_draft.conflict(action, &binding) {
                app.keybind_conflict = Some(crate::app::KeybindConflict {
                    action,
                    binding,
                    existing,
                });
                app.overlay = Overlay::KeybindConflict;
            } else {
                app.keybind_draft.set(action, binding);
            }
            app.keybind_capture = false;
        }
        return;
    }
    match key.code {
        KeyCode::Esc => {
            app.keybind_draft = app.keybinds.clone();
            app.overlay = Overlay::Preferences;
            app.overlay_selection = 5;
        }
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down => {
            app.overlay_selection =
                (app.overlay_selection + 1).min(crate::keybind::Action::ALL.len() - 1)
        }
        KeyCode::Enter => app.keybind_capture = true,
        KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::SHIFT) => {
            app.keybind_draft.reset_all();
            app.flash("All bindings reset to defaults; save to apply");
        }
        KeyCode::Char('r') => {
            app.keybind_draft.reset(action);
            app.flash(format!("{} reset; save to apply", action.name()));
        }
        KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.keybinds = app.keybind_draft.clone();
            app.dirty = true;
            app.flash("Key bindings saved");
        }
        _ => {}
    }
}

fn handle_code_actions(app: &mut App, key: KeyEvent) {
    let blocks = app.code_blocks();
    let Some(block) = blocks.get(app.code_block_selection) else {
        app.overlay = Overlay::None;
        return;
    };
    let action_count = if crate::markdown::is_runnable_language(&block.language) {
        3
    } else {
        2
    };
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => {
            app.code_block_selection = app.code_block_selection.saturating_sub(1);
            app.code_action_selection = 0;
        }
        KeyCode::Down => {
            app.code_block_selection = (app.code_block_selection + 1).min(blocks.len() - 1);
            app.code_action_selection = 0;
        }
        KeyCode::Left | KeyCode::BackTab => {
            app.code_action_selection = app.code_action_selection.saturating_sub(1)
        }
        KeyCode::Right | KeyCode::Tab => {
            app.code_action_selection = (app.code_action_selection + 1).min(action_count - 1)
        }
        KeyCode::Enter => match app.code_action_selection {
            0 => app.copy_selected_code(),
            1 => {
                app.code_save_path.clear();
                app.overlay = Overlay::CodeSavePath;
            }
            2 if crate::markdown::is_runnable_language(&block.language) => {
                app.overlay = Overlay::CodeRunConfirm
            }
            _ => {}
        },
        _ => {}
    }
}

fn handle_recall(app: &mut App, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if !app.recall_editing {
        match key.code {
            KeyCode::Esc => {
                app.overlay = Overlay::Preferences;
                app.overlay_selection = 4;
            }
            KeyCode::Up => app.recall_field = app.recall_field.saturating_sub(1),
            KeyCode::Down => app.recall_field = (app.recall_field + 1).min(10),
            KeyCode::Left => {
                adjust_recall_number(app, false);
            }
            KeyCode::Right => {
                adjust_recall_number(app, true);
            }
            KeyCode::Enter | KeyCode::Char(' ') if app.recall_field == 2 => app.open_select(
                crate::app::SelectKind::IndexingMode,
                Overlay::Recall,
                app.recall_field,
            ),
            KeyCode::Enter if app.recall_field == 4 => {
                app.recall_draft.context_compaction = !app.recall_draft.context_compaction
            }
            KeyCode::Char('s') if ctrl => {
                app.recall_draft.chunk_target_tokens =
                    app.recall_draft.chunk_target_tokens.clamp(1_000, 100_000);
                app.recall_draft.max_results = app.recall_draft.max_results.clamp(1, 25);
                app.recall_draft.compaction_start_percent =
                    app.recall_draft.compaction_start_percent.clamp(20, 95);
                app.recall_draft.compaction_target_percent =
                    app.recall_draft.compaction_target_percent.clamp(
                        10,
                        app.recall_draft.compaction_start_percent.saturating_sub(5),
                    );
                app.recall_draft.response_reserve_percent =
                    app.recall_draft.response_reserve_percent.clamp(5, 50);
                app.recall_draft.fallback_context_tokens = app
                    .recall_draft
                    .fallback_context_tokens
                    .clamp(4_000, 1_000_000);
                app.recall_draft.recent_message_window =
                    app.recall_draft.recent_message_window.clamp(2, 100);
                app.recall_draft.web_cache_ttl_secs =
                    app.recall_draft.web_cache_ttl_secs.clamp(0, 604_800);
                if app.recall_draft.web_cache_ttl_secs != app.recall_config.web_cache_ttl_secs {
                    let mut web = app.search_config.clone();
                    web.page_cache_ttl_secs = app.recall_draft.web_cache_ttl_secs;
                    if let Err(error) = crate::web::save_config(&web) {
                        app.flash(error);
                        return;
                    }
                    app.search_config = web.clone();
                    app.search_draft = web;
                }
                app.recall_config = app.recall_draft.clone();
                app.dirty = true;
                app.flash("Recall settings saved");
            }
            KeyCode::Char('r') => {
                app.recall_rebuild = true;
                app.recall_index_pending = true;
                app.recall_status = "Reindex queued…".into();
            }
            KeyCode::Enter => app.recall_editing = true,
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Enter => app.recall_editing = false,
        KeyCode::Left => {
            adjust_recall_number(app, false);
        }
        KeyCode::Right => {
            adjust_recall_number(app, true);
        }
        KeyCode::Backspace => match app.recall_field {
            0 => {
                app.recall_draft.summarizer_model.pop();
            }
            1 => app.recall_draft.chunk_target_tokens /= 10,
            3 => app.recall_draft.max_results /= 10,
            5 => app.recall_draft.compaction_start_percent /= 10,
            6 => app.recall_draft.compaction_target_percent /= 10,
            7 => app.recall_draft.response_reserve_percent /= 10,
            8 => app.recall_draft.fallback_context_tokens /= 10,
            9 => app.recall_draft.recent_message_window /= 10,
            10 => app.recall_draft.web_cache_ttl_secs /= 10,
            _ => {}
        },
        KeyCode::Char(c) if !ctrl => match app.recall_field {
            0 => app.recall_draft.summarizer_model.push(c),
            1 if c.is_ascii_digit() => {
                app.recall_draft.chunk_target_tokens = app
                    .recall_draft
                    .chunk_target_tokens
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as usize)
                    .min(100_000)
            }
            3 if c.is_ascii_digit() => {
                app.recall_draft.max_results = app
                    .recall_draft
                    .max_results
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as usize)
                    .min(25)
            }
            5 if c.is_ascii_digit() => {
                app.recall_draft.compaction_start_percent = app
                    .recall_draft
                    .compaction_start_percent
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as u8)
                    .min(100)
            }
            6 if c.is_ascii_digit() => {
                app.recall_draft.compaction_target_percent = app
                    .recall_draft
                    .compaction_target_percent
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as u8)
                    .min(100)
            }
            7 if c.is_ascii_digit() => {
                app.recall_draft.response_reserve_percent = app
                    .recall_draft
                    .response_reserve_percent
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as u8)
                    .min(100)
            }
            8 if c.is_ascii_digit() => {
                app.recall_draft.fallback_context_tokens = app
                    .recall_draft
                    .fallback_context_tokens
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as usize)
                    .min(1_000_000)
            }
            9 if c.is_ascii_digit() => {
                app.recall_draft.recent_message_window = app
                    .recall_draft
                    .recent_message_window
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as usize)
                    .min(100)
            }
            10 if c.is_ascii_digit() => {
                app.recall_draft.web_cache_ttl_secs = app
                    .recall_draft
                    .web_cache_ttl_secs
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap_or(0) as u64)
                    .min(604_800)
            }
            _ => {}
        },
        _ => {}
    }
}

fn adjust_recall_number(app: &mut App, increase: bool) -> bool {
    macro_rules! adjust {
        ($field:expr, $step:expr, $min:expr, $max:expr) => {{
            $field = if increase {
                $field.saturating_add($step).min($max)
            } else {
                $field.saturating_sub($step).max($min)
            };
            true
        }};
    }
    match app.recall_field {
        1 => adjust!(app.recall_draft.chunk_target_tokens, 1_000, 1_000, 100_000),
        3 => adjust!(app.recall_draft.max_results, 1, 1, 25),
        5 => adjust!(app.recall_draft.compaction_start_percent, 1, 20, 95),
        6 => adjust!(app.recall_draft.compaction_target_percent, 1, 10, 90),
        7 => adjust!(app.recall_draft.response_reserve_percent, 1, 5, 50),
        8 => adjust!(
            app.recall_draft.fallback_context_tokens,
            1_000,
            4_000,
            1_000_000
        ),
        9 => adjust!(app.recall_draft.recent_message_window, 1, 2, 100),
        10 => adjust!(app.recall_draft.web_cache_ttl_secs, 30, 0, 604_800),
        _ => false,
    }
}

fn finish_filesystem_confirmation(app: &mut App, choice: crate::app::ConfirmationChoice) {
    if choice == crate::app::ConfirmationChoice::AllowChat {
        app.filesystem_write_allowed_chats.insert(app.chat().id);
    }
    if let Some(confirm) = app.filesystem_confirmation.take() {
        let _ = confirm.responder.send(choice);
    }
    app.overlay = Overlay::None;
    app.overlay_selection = 0;
}

fn finish_command_confirmation(app: &mut App, choice: crate::app::ConfirmationChoice) {
    if choice == crate::app::ConfirmationChoice::AllowChat {
        app.command_allowed_chats.insert(app.chat().id);
    }
    if let Some(confirm) = app.command_confirmation.take() {
        let _ = confirm.responder.send(choice);
    }
    app.overlay = Overlay::None;
    app.overlay_selection = 0;
}

fn handle_rename(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.rename_input.clear();
            app.overlay = Overlay::None;
        }
        KeyCode::Enter => app.commit_rename(),
        KeyCode::Backspace => {
            app.rename_input.pop();
        }
        KeyCode::Delete => app.rename_input.clear(),
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.rename_input.push(c)
        }
        _ => {}
    }
}

fn handle_api_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('k') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.codex_cancel_login_pending = true;
        }
        KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.codex_login_pending = true;
        }
        KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.codex_logout_pending = true;
        }
        KeyCode::Esc => {
            app.secret_input.fill('\0');
            app.secret_input.clear();
            app.overlay = Overlay::Settings;
            app.overlay_selection = 0;
        }
        KeyCode::Enter => {
            let secret = app.secret_input.iter().collect::<String>();
            if secret.trim().is_empty() {
                app.flash("Paste an API key first");
            } else {
                match secrets::save_openrouter_key(&secret) {
                    Ok(()) => {
                        app.set_provider_hint_from_key(&secret);
                        app.openrouter_credits_usd = None;
                        app.openrouter_credits_error = None;
                        app.credits_pending = true;
                        app.flash("OpenRouter key saved locally");
                        app.overlay = Overlay::Settings;
                        app.secret_input.fill('\0');
                        app.secret_input.clear();
                    }
                    Err(error) => app.flash(format!("Could not save API key: {error}")),
                }
            }
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            match secrets::delete_openrouter_key() {
                Ok(()) => {
                    app.refresh_provider_hint();
                    app.openrouter_credits_usd = None;
                    app.openrouter_credits_error = None;
                    app.credits_pending = false;
                    app.flash("Stored API key removed");
                }
                Err(error) => app.flash(error.to_string()),
            }
        }
        KeyCode::Backspace => {
            app.secret_input.pop();
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.secret_input.push(c)
        }
        _ => {}
    }
}

fn handle_search_settings(app: &mut App, key: KeyEvent) {
    if app.search_editing {
        match key.code {
            KeyCode::Esc => {
                app.search_editing = false;
                app.search_input.clear();
                app.secret_input.fill('\0');
                app.secret_input.clear();
            }
            KeyCode::Enter => {
                if app.search_field == 1 {
                    let secret = app.secret_input.iter().collect::<String>();
                    match secrets::save_search_key(app.search_draft.backend, &secret) {
                        Ok(()) => {
                            app.search_editing = false;
                            app.secret_input.fill('\0');
                            app.secret_input.clear();
                            app.flash("Search key saved; paid searches stay unchanged");
                        }
                        Err(error) => app.flash(error.to_string()),
                    }
                } else {
                    app.search_draft.searxng_url = app.search_input.trim().to_owned();
                    app.search_editing = false;
                    app.search_input.clear();
                }
            }
            KeyCode::Backspace => {
                if app.search_field == 1 {
                    app.secret_input.pop();
                } else {
                    app.search_input.pop();
                }
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL) && !c.is_control() =>
            {
                if app.search_field == 1 && app.secret_input.len() < 4096 {
                    app.secret_input.push(c);
                } else if app.search_field == 5 && app.search_input.len() < 4096 {
                    app.search_input.push(c);
                }
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc => {
            app.search_draft = app.search_config.clone();
            app.overlay = Overlay::Preferences;
            app.overlay_selection = 3;
        }
        KeyCode::Up => app.search_field = app.search_field.saturating_sub(1),
        KeyCode::Down => app.search_field = (app.search_field + 1).min(13),
        KeyCode::Enter if matches!(app.search_field, 1 | 5) => {
            if app.search_field == 1 && !app.search_draft.backend.paid() {
                app.flash("This provider does not use an API key");
                return;
            }
            app.search_editing = true;
            app.secret_input.fill('\0');
            app.secret_input.clear();
            app.search_input = if app.search_field == 5 {
                app.search_draft.searxng_url.clone()
            } else {
                String::new()
            };
        }
        KeyCode::Char('d')
            if key.modifiers.contains(KeyModifiers::CONTROL) && app.search_field == 1 =>
        {
            match secrets::delete_search_key(app.search_draft.backend) {
                Ok(()) => {
                    app.flash("Local search key removed; environment keys still take precedence")
                }
                Err(error) => app.flash(error.to_string()),
            }
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Enter => {
            let up = key.code != KeyCode::Left;
            let c = &mut app.search_draft;
            fn adjust(v: usize, up: bool, step: usize, min: usize, max: usize) -> usize {
                (if up {
                    v.saturating_add(step)
                } else {
                    v.saturating_sub(step)
                })
                .clamp(min, max)
            }
            match app.search_field {
                0 => {
                    let all = crate::web::SearchBackend::ALL;
                    let index = all.iter().position(|b| *b == c.backend).unwrap_or(0);
                    c.backend = all[if up {
                        (index + 1) % all.len()
                    } else {
                        (index + all.len() - 1) % all.len()
                    }];
                    c.mode = c.backend.modes()[0].into();
                    // Switching providers never transfers a billing grant.
                    c.allow_paid = false;
                }
                2 => {
                    let modes = c.backend.modes();
                    let index = modes
                        .iter()
                        .position(|m| *m == c.effective_mode())
                        .unwrap_or(0);
                    c.mode = modes[if up {
                        (index + 1) % modes.len()
                    } else {
                        (index + modes.len() - 1) % modes.len()
                    }]
                    .into();
                }
                3 => c.allow_paid = !c.allow_paid,
                4 => c.max_results = adjust(c.max_results, up, 1, 1, 10),
                6 => c.allow_private_searxng = !c.allow_private_searxng,
                7 => c.max_queries = adjust(c.max_queries, up, 1, 1, 100),
                8 => c.max_pages = adjust(c.max_pages, up, 1, 1, 100),
                9 => c.max_response_tokens = adjust(c.max_response_tokens, up, 100, 128, 8000),
                10 => c.max_total_tokens = adjust(c.max_total_tokens, up, 1000, 128, 200000),
                11 => {
                    c.max_spend_usd =
                        (c.max_spend_usd + if up { 0.01 } else { -0.01 }).clamp(0.0, 100.0)
                }
                12 => c.timeout_secs = adjust(c.timeout_secs as usize, up, 1, 1, 60) as u64,
                13 => {
                    c.page_cache_ttl_secs =
                        adjust(c.page_cache_ttl_secs as usize, up, 300, 0, 604800) as u64
                }
                _ => {}
            }
        }
        KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            match crate::web::save_config(&app.search_draft) {
                Ok(()) => {
                    app.search_config = app.search_draft.clone();
                    app.recall_config.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
                    app.recall_draft.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
                    app.dirty = true;
                    app.flash("Shared web research settings saved");
                }
                Err(error) => app.flash(error),
            }
        }
        _ => {}
    }
}

fn handle_models(app: &mut App, key: KeyEvent) {
    let matches = filtered_models(app);
    match key.code {
        KeyCode::Esc => {
            if app.model_picker_target == ModelPickerTarget::QuickChat {
                app.overlay = Overlay::None;
            } else if app.model_picker_target == ModelPickerTarget::Preset {
                app.preset_editing = false;
                app.overlay = Overlay::PresetEdit;
            } else {
                app.overlay = Overlay::ModelSettings;
                app.overlay_selection = match app.model_picker_target {
                    ModelPickerTarget::ChatPrimary => 0,
                    ModelPickerTarget::QuickChat => 0,
                    ModelPickerTarget::MultimediaFallback => 2,
                    ModelPickerTarget::Image => 3,
                    ModelPickerTarget::Summarizer => 4,
                    ModelPickerTarget::Naming => 5,
                    ModelPickerTarget::Idea => 6,
                    ModelPickerTarget::MemoryModel => 7,
                    ModelPickerTarget::Preset => 0,
                };
            }
        }
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down => {
            app.overlay_selection = (app.overlay_selection + 1).min(matches.len().saturating_sub(1))
        }
        KeyCode::Enter => {
            if let Some(model) = matches.get(app.overlay_selection) {
                if app.is_chat_thinking(app.active_chat_id())
                    && matches!(
                        app.model_picker_target,
                        ModelPickerTarget::QuickChat | ModelPickerTarget::ChatPrimary
                    )
                {
                    app.flash("Stop the current response before switching models");
                    return;
                }
                match app.model_picker_target {
                    ModelPickerTarget::QuickChat => {
                        app.chats[app.active_chat].model = (*model).clone();
                        app.overlay = Overlay::None;
                        app.flash(format!("Model changed to {model}"));
                    }
                    ModelPickerTarget::Preset => {
                        app.preset_draft.model = (*model).clone();
                        app.preset_editing = false;
                        app.overlay = Overlay::PresetEdit;
                    }
                    ModelPickerTarget::ChatPrimary => {
                        app.chats[app.active_chat].model = (*model).clone();
                        app.overlay = Overlay::ModelSettings;
                        app.overlay_selection = 0;
                    }
                    ModelPickerTarget::MultimediaFallback => {
                        app.multimedia_fallback_model = (*model).clone();
                        app.overlay = Overlay::ModelSettings;
                        app.overlay_selection = 2;
                    }
                    ModelPickerTarget::Image => {
                        app.image_model = (*model).clone();
                        app.overlay = Overlay::ModelSettings;
                        app.overlay_selection = 3;
                    }
                    ModelPickerTarget::Summarizer => {
                        app.recall_config.summarizer_model = (*model).clone();
                        app.recall_draft.summarizer_model = (*model).clone();
                        app.overlay = Overlay::ModelSettings;
                        app.overlay_selection = 4;
                    }
                    ModelPickerTarget::Naming => {
                        app.naming_model = (*model).clone();
                        app.overlay = Overlay::ModelSettings;
                        app.overlay_selection = 5;
                    }
                    ModelPickerTarget::Idea => {
                        app.idea_model = (*model).clone();
                        app.new_chat_suggestions = true;
                        app.overlay = Overlay::ModelSettings;
                        app.overlay_selection = 6;
                    }
                    ModelPickerTarget::MemoryModel => {
                        app.memory_model = (*model).clone();
                        app.memory_enrichment_pending = true;
                        app.overlay = Overlay::ModelSettings;
                        app.overlay_selection = 7;
                    }
                }
                app.dirty = true;
            }
        }
        KeyCode::Backspace => {
            app.model_query.pop();
            app.overlay_selection = 0;
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.model_query.push(c);
            app.overlay_selection = 0;
        }
        _ => {}
    }
}

fn handle_model_settings(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::Settings;
            app.overlay_selection = 1;
        }
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down => app.overlay_selection = (app.overlay_selection + 1).min(7),
        KeyCode::Enter => {
            if app.overlay_selection == 1 {
                app.open_select(
                    crate::app::SelectKind::DefaultReasoning,
                    Overlay::ModelSettings,
                    1,
                );
                return;
            }
            app.model_picker_target = match app.overlay_selection {
                0 => ModelPickerTarget::ChatPrimary,
                2 => ModelPickerTarget::MultimediaFallback,
                3 => ModelPickerTarget::Image,
                4 => ModelPickerTarget::Summarizer,
                5 => ModelPickerTarget::Naming,
                6 => ModelPickerTarget::Idea,
                _ => ModelPickerTarget::MemoryModel,
            };
            app.model_query.clear();
            app.overlay_selection = 0;
            app.models_pending = app.models.is_empty();
            app.overlay = Overlay::Models;
        }
        _ => {}
    }
}

fn handle_attachment_path(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.attachment_path_input.clear();
            app.overlay = Overlay::None;
        }
        KeyCode::Enter => {
            let path = app.attachment_path_input.iter().collect::<String>();
            app.attachment_path_input.clear();
            app.overlay = Overlay::None;
            app.add_attachment(&path);
        }
        KeyCode::Backspace => {
            app.attachment_path_input.pop();
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.attachment_path_input.push(c)
        }
        _ => {}
    }
}

fn filtered_models(app: &App) -> Vec<String> {
    let query = app.model_query.iter().collect::<String>().to_lowercase();
    app.models
        .iter()
        .filter(|model| {
            if app.model_picker_target == ModelPickerTarget::Image {
                app.image_models.contains_key(*model)
            } else {
                matches!(
                    app.model_picker_target,
                    ModelPickerTarget::Summarizer
                        | ModelPickerTarget::Naming
                        | ModelPickerTarget::Idea
                        | ModelPickerTarget::MemoryModel
                ) || app.tool_models.contains(*model)
            }
        })
        .filter(|model| model.to_lowercase().contains(&query))
        .cloned()
        .collect()
}

fn filtered_presets(app: &App) -> Vec<usize> {
    let query = app.preset_query.iter().collect::<String>().to_lowercase();
    app.presets
        .iter()
        .enumerate()
        .filter(|(_, p)| p.name.to_lowercase().contains(&query))
        .map(|(i, _)| i)
        .collect()
}
fn handle_quick_preset(app: &mut App, key: KeyEvent) {
    let matches = filtered_presets(app);
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down => app.overlay_selection = (app.overlay_selection + 1).min(matches.len()),
        KeyCode::Backspace => {
            app.preset_query.pop();
            app.overlay_selection = 0;
        }
        KeyCode::Char('p') => {
            if let Some(index) = app
                .overlay_selection
                .checked_sub(1)
                .and_then(|selection| matches.get(selection))
            {
                app.pin_preset(*index);
            } else {
                app.flash("Select a preset to pin");
            }
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.preset_query.push(c);
            app.overlay_selection = 0;
        }
        KeyCode::Enter => {
            if app.overlay_selection == 0 {
                app.clear_preset();
            } else if let Some(index) = matches.get(app.overlay_selection - 1) {
                app.apply_preset_index(*index);
            }
            app.overlay = Overlay::None;
            app.flash("Preset applied");
        }
        _ => {}
    }
}
fn handle_presets(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::Settings;
            app.overlay_selection = 4;
        }
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down => {
            app.overlay_selection =
                (app.overlay_selection + 1).min(app.presets.len().saturating_sub(1))
        }
        KeyCode::Char('n') => app.begin_new_preset(),
        KeyCode::Enter => app.begin_edit_preset(),
        KeyCode::Char('d') => app.delete_preset(),
        KeyCode::Char('p') if !app.presets.is_empty() => app.pin_preset(app.overlay_selection),
        _ => {}
    }
}
fn handle_preset_edit(app: &mut App, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if !app.preset_editing {
        match key.code {
            KeyCode::Esc => app.overlay = Overlay::Presets,
            KeyCode::Char('s') if ctrl => app.save_preset(),
            KeyCode::Up => app.preset_field = app.preset_field.saturating_sub(1),
            KeyCode::Down => app.preset_field = (app.preset_field + 1).min(7),
            KeyCode::Left if app.preset_field == 3 => {
                app.preset_draft.max_tool_rounds =
                    app.preset_draft.max_tool_rounds.saturating_sub(1).max(1)
            }
            KeyCode::Right if app.preset_field == 3 => {
                app.preset_draft.max_tool_rounds =
                    app.preset_draft.max_tool_rounds.saturating_add(1).min(32)
            }
            KeyCode::Enter if app.preset_field == 1 => {
                app.model_query.clear();
                app.overlay_selection = 0;
                app.model_picker_target = ModelPickerTarget::Preset;
                app.models_pending = true;
                app.overlay = Overlay::Models;
            }
            KeyCode::Enter | KeyCode::Char(' ') if app.preset_field == 4 => app.open_select(
                crate::app::SelectKind::MemoryAccess,
                Overlay::PresetEdit,
                app.preset_field,
            ),
            KeyCode::Right if app.preset_field == 4 => {
                app.preset_draft.memory_access = app.preset_draft.memory_access.next()
            }
            KeyCode::Left if app.preset_field == 4 => {
                app.preset_draft.memory_access = app.preset_draft.memory_access.previous()
            }
            KeyCode::Enter | KeyCode::Char(' ') if app.preset_field == 5 => app.open_select(
                crate::app::SelectKind::FilesystemAccess,
                Overlay::PresetEdit,
                app.preset_field,
            ),
            KeyCode::Right if app.preset_field == 5 => {
                app.preset_draft.filesystem_access = app.preset_draft.filesystem_access.next()
            }
            KeyCode::Left if app.preset_field == 5 => {
                app.preset_draft.filesystem_access = app.preset_draft.filesystem_access.previous()
            }
            KeyCode::Enter | KeyCode::Char(' ') if app.preset_field == 6 => app.open_select(
                crate::app::SelectKind::ComputerAccess,
                Overlay::PresetEdit,
                app.preset_field,
            ),
            KeyCode::Right if app.preset_field == 6 => {
                app.preset_draft.computer_access = app.preset_draft.computer_access.next()
            }
            KeyCode::Left if app.preset_field == 6 => {
                app.preset_draft.computer_access = app.preset_draft.computer_access.previous()
            }
            KeyCode::Enter if app.preset_field == 2 => app.begin_preset_prompt_edit(),
            KeyCode::Enter => app.preset_editing = true,
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc => app.preset_editing = false,
        KeyCode::Char('s') if ctrl => app.save_preset(),
        KeyCode::Tab => {
            app.preset_editing = false;
            app.preset_field = (app.preset_field + 1) % 8;
        }
        KeyCode::BackTab => {
            app.preset_editing = false;
            app.preset_field = (app.preset_field + 7) % 8;
        }
        KeyCode::Enter if app.preset_field == 2 => app.preset_prompt_insert('\n'),
        KeyCode::Enter => app.preset_editing = false,
        KeyCode::Left if app.preset_field == 2 => {
            app.preset_prompt_move_horizontal(false, ctrl, shift)
        }
        KeyCode::Right if app.preset_field == 2 => {
            app.preset_prompt_move_horizontal(true, ctrl, shift)
        }
        KeyCode::Left if app.preset_field == 3 => {
            app.preset_draft.max_tool_rounds =
                app.preset_draft.max_tool_rounds.saturating_sub(1).max(1)
        }
        KeyCode::Right if app.preset_field == 3 => {
            app.preset_draft.max_tool_rounds =
                app.preset_draft.max_tool_rounds.saturating_add(1).min(32)
        }
        KeyCode::Up if app.preset_field == 2 => app.preset_prompt_move_vertical(false, shift),
        KeyCode::Down if app.preset_field == 2 => app.preset_prompt_move_vertical(true, shift),
        KeyCode::Home if app.preset_field == 2 => app.preset_prompt_move_boundary(false, shift),
        KeyCode::End if app.preset_field == 2 => app.preset_prompt_move_boundary(true, shift),
        KeyCode::Delete if app.preset_field == 2 => app.preset_prompt_delete(),
        KeyCode::Backspace if app.preset_field == 2 => app.preset_prompt_backspace(ctrl),
        KeyCode::Backspace => match app.preset_field {
            0 => {
                app.preset_draft.name.pop();
            }
            1 => {}
            2 => {}
            7 => {
                app.preset_draft.icon.pop();
            }
            _ => app.preset_draft.max_tool_rounds = (app.preset_draft.max_tool_rounds / 10).max(1),
        },
        KeyCode::Char(c) if !ctrl => match app.preset_field {
            0 => app.preset_draft.name.push(c),
            1 => {}
            2 => app.preset_prompt_insert(c),
            3 if c.is_ascii_digit() => {
                let digit = c.to_digit(10).unwrap_or(0) as u8;
                app.preset_draft.max_tool_rounds = app
                    .preset_draft
                    .max_tool_rounds
                    .saturating_mul(10)
                    .saturating_add(digit)
                    .clamp(1, 32);
            }
            7 => app.preset_draft.icon.push(c),
            _ => {}
        },
        _ => {}
    }
}

fn handle_memories(app: &mut App, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Esc => {
            app.memory_map_drag = None;
            app.memory_list_dragging = false;
            app.overlay = Overlay::Settings;
            app.overlay_selection = 5
        }
        KeyCode::Up if !app.memories.is_empty() => {
            let index = if app.memory_selected {
                app.overlay_selection.saturating_sub(1)
            } else {
                app.memories.len() - 1
            };
            app.select_memory(index, true);
        }
        KeyCode::Down if !app.memories.is_empty() => {
            let index = if app.memory_selected {
                (app.overlay_selection + 1).min(app.memories.len() - 1)
            } else {
                0
            };
            app.select_memory(index, true);
        }
        KeyCode::Left => app.memory_query_move(false, ctrl, shift),
        KeyCode::Right => app.memory_query_move(true, ctrl, shift),
        KeyCode::Home => app.memory_query_move_boundary(false, shift),
        KeyCode::End => app.memory_query_move_boundary(true, shift),
        KeyCode::Char('n') if ctrl => app.begin_memory(None),
        KeyCode::Enter => {
            if app.memory_selected {
                app.begin_memory(Some(app.overlay_selection))
            }
        }
        KeyCode::Char('d') if ctrl => {
            if app.memory_selected {
                app.begin_memory(Some(app.overlay_selection));
                app.overlay = Overlay::MemoryDeleteConfirm;
            }
        }
        KeyCode::Backspace => app.memory_query_backspace(ctrl),
        KeyCode::Delete => app.memory_query_delete(),
        KeyCode::Char(c) if !ctrl => app.memory_query_insert(c),
        _ => {}
    }
}
fn handle_memory_edit(app: &mut App, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if !app.memory_editing {
        match key.code {
            KeyCode::Esc => app.overlay = Overlay::Memories,
            KeyCode::Char('s') if ctrl => app.save_memory(),
            KeyCode::Up => app.memory_field = app.memory_field.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => app.memory_field = (app.memory_field + 1).min(9),
            KeyCode::BackTab => app.memory_field = app.memory_field.saturating_sub(1),
            KeyCode::Left if app.memory_field == 5 => {
                app.memory_draft.importance = app.memory_draft.importance.saturating_sub(1).max(1)
            }
            KeyCode::Right if app.memory_field == 5 => {
                app.memory_draft.importance = app.memory_draft.importance.saturating_add(1).min(10)
            }
            KeyCode::Enter if app.memory_field == 3 => {
                app.memory_draft.scope = match app.memory_draft.scope.as_str() {
                    "global" => "project".into(),
                    "project" | "workspace" => "conversation".into(),
                    _ => "global".into(),
                }
            }
            KeyCode::Enter if app.memory_field == 4 => {
                app.memory_draft.kind = next_memory_kind(&app.memory_draft.kind).into()
            }
            KeyCode::Enter if app.memory_field == 7 => app.go_to_memory_source(),
            KeyCode::Enter if app.memory_field == 8 => {
                if app.editing_memory.is_some() {
                    app.overlay = Overlay::MemoryDeleteConfirm;
                } else {
                    app.flash("Save the memory before deleting it");
                }
            }
            KeyCode::Enter if app.memory_field == 9 => app.save_memory(),
            KeyCode::Enter if matches!(app.memory_field, 0 | 1 | 2 | 6) => {
                app.memory_editing = true
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc => app.memory_editing = false,
        KeyCode::Char('s') if ctrl => app.save_memory(),
        KeyCode::Enter if app.memory_field == 2 => app.memory_draft.content.push('\n'),
        KeyCode::Enter => app.memory_editing = false,
        KeyCode::Left if app.memory_field == 5 => {
            app.memory_draft.importance = app.memory_draft.importance.saturating_sub(1).max(1)
        }
        KeyCode::Right if app.memory_field == 5 => {
            app.memory_draft.importance = app.memory_draft.importance.saturating_add(1).min(10)
        }
        KeyCode::Backspace => match app.memory_field {
            0 => {
                app.memory_draft.generated.emoji.pop();
                app.memory_generated_changed = true;
            }
            1 => {
                app.memory_draft.generated.short_title.pop();
                app.memory_generated_changed = true;
            }
            2 => {
                app.memory_draft.content.pop();
            }
            5 => app.memory_draft.importance = (app.memory_draft.importance / 10).max(1),
            6 => {
                app.memory_keywords_input.pop();
            }
            _ => {}
        },
        KeyCode::Char(c) if !ctrl => match app.memory_field {
            0 => {
                app.memory_draft.generated.emoji.push(c);
                app.memory_generated_changed = true;
            }
            1 => {
                app.memory_draft.generated.short_title.push(c);
                app.memory_generated_changed = true;
            }
            2 => app.memory_draft.content.push(c),
            5 if c.is_ascii_digit() => {
                app.memory_draft.importance = c.to_digit(10).unwrap_or(1).clamp(1, 10) as i64
            }
            6 => app.memory_keywords_input.push(c),
            _ => {}
        },
        _ => {}
    }
}

fn next_memory_kind(kind: &str) -> &'static str {
    match kind {
        "preference" => "fact",
        "fact" => "project_fact",
        "project_fact" => "decision",
        "decision" => "procedure",
        "procedure" => "event",
        "event" => "relationship",
        "relationship" => "temporary_context",
        _ => "preference",
    }
}

fn handle_tasks(app: &mut App, key: KeyEvent) {
    if app.task_editing {
        match key.code {
            KeyCode::Esc => {
                app.task_editing = false;
                app.task_input.clear();
            }
            KeyCode::Enter => {
                let title = app.task_input.iter().collect::<String>().trim().to_owned();
                if !title.is_empty()
                    && let Some(task) = app.chats[app.active_chat]
                        .tasks
                        .get_mut(app.overlay_selection)
                {
                    task.title = title;
                    app.dirty = true;
                }
                app.task_editing = false;
                app.task_input.clear();
            }
            KeyCode::Backspace => {
                app.task_input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.task_input.push(c)
            }
            _ => {}
        }
        return;
    }
    let len = app.chat().tasks.len();
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => app.overlay_selection = app.overlay_selection.saturating_sub(1),
        KeyCode::Down => {
            app.overlay_selection = (app.overlay_selection + 1).min(len.saturating_sub(1))
        }
        KeyCode::Left | KeyCode::Right if len > 0 => {
            let task = &mut app.chats[app.active_chat].tasks[app.overlay_selection];
            task.status = task.status.next();
            app.dirty = true;
        }
        KeyCode::Enter if len > 0 => {
            app.task_input = app.chat().tasks[app.overlay_selection]
                .title
                .chars()
                .collect();
            app.task_editing = true;
        }
        KeyCode::Char('d') if len > 0 => {
            app.chats[app.active_chat]
                .tasks
                .remove(app.overlay_selection);
            app.overlay_selection = app
                .overlay_selection
                .min(app.chat().tasks.len().saturating_sub(1));
            app.dirty = true;
        }
        _ => {}
    }
}

fn handle_appearance(app: &mut App, key: KeyEvent) {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let custom = app.appearance_draft.theme.is_custom();
    let color_count = crate::theme::COLOR_NAMES.len();
    let options = if custom { color_count + 2 } else { 2 };
    let last = options + 10;
    let color_index = app
        .overlay_selection
        .checked_sub(1)
        .filter(|index| custom && *index < color_count);
    match key.code {
        KeyCode::Esc => {
            app.appearance_draft = app.theme_config.clone();
            app.overlay = Overlay::Settings;
            app.overlay_selection = 2;
        }
        KeyCode::Char('s') if control => {
            if app.appearance_draft.validate() {
                app.theme_config = app.appearance_draft.clone();
                app.dirty = true;
                app.flash("Theme saved");
            } else {
                app.flash(
                    "Colors must be six-digit hex codes, or transparent for Background and Surface",
                );
            }
        }
        KeyCode::Char('t') if color_index.is_some_and(|index| index < 2) && !control => {
            let index = color_index.unwrap();
            let replacement =
                if app.appearance_draft.values()[index].eq_ignore_ascii_case("transparent") {
                    crate::theme::ThemeConfig::default().values()[index].to_owned()
                } else {
                    "transparent".to_owned()
                };
            app.appearance_draft.set(index, replacement);
        }
        KeyCode::Up => {
            app.overlay_selection = if app.overlay_selection == options {
                if custom { color_count } else { 0 }
            } else {
                app.overlay_selection.saturating_sub(1)
            }
        }
        KeyCode::Down => {
            app.overlay_selection = if app.overlay_selection == if custom { color_count } else { 0 }
            {
                options
            } else {
                (app.overlay_selection + 1).min(last)
            }
        }
        KeyCode::Left if app.overlay_selection == 0 => {
            app.appearance_draft.theme = app.appearance_draft.theme.previous()
        }
        KeyCode::Right if app.overlay_selection == 0 => {
            app.appearance_draft.theme = app.appearance_draft.theme.next()
        }
        KeyCode::Enter | KeyCode::Char(' ') if app.overlay_selection == 0 => app.open_select(
            crate::app::SelectKind::Theme,
            Overlay::Appearance,
            app.overlay_selection,
        ),
        KeyCode::Enter | KeyCode::Char(' ') if app.overlay_selection == options => app.open_select(
            crate::app::SelectKind::ConversationLayout,
            Overlay::Appearance,
            app.overlay_selection,
        ),
        KeyCode::Left if app.overlay_selection == options => {
            app.appearance_draft.conversation_layout =
                app.appearance_draft.conversation_layout.previous()
        }
        KeyCode::Right if app.overlay_selection == options => {
            app.appearance_draft.conversation_layout =
                app.appearance_draft.conversation_layout.next()
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
            if app.overlay_selection == options + 1 =>
        {
            app.appearance_draft.work_activity_panel = !app.appearance_draft.work_activity_panel
        }
        KeyCode::Left if app.overlay_selection == options + 5 => {
            app.appearance_draft.sidebar_width =
                app.appearance_draft.sidebar_width.saturating_sub(1).max(20)
        }
        KeyCode::Right | KeyCode::Enter if app.overlay_selection == options + 5 => {
            app.appearance_draft.sidebar_width = (app.appearance_draft.sidebar_width + 1).min(48)
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
            if app.overlay_selection == options + 6 =>
        {
            app.appearance_draft.show_message_costs = !app.appearance_draft.show_message_costs
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
            if app.overlay_selection == options + 7 =>
        {
            app.appearance_draft.user_messages_right = !app.appearance_draft.user_messages_right
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
            if app.overlay_selection == options + 8 =>
        {
            app.appearance_draft.message_info = !app.appearance_draft.message_info
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
            if app.overlay_selection == options + 9 =>
        {
            app.appearance_draft.show_conversation_modes =
                !app.appearance_draft.show_conversation_modes
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
            if app.overlay_selection == options + 10 =>
        {
            app.appearance_draft.group_conversations_by_age =
                !app.appearance_draft.group_conversations_by_age
        }
        KeyCode::Left if app.overlay_selection == options + 3 => {
            app.appearance_draft.animations = app.appearance_draft.animations.previous()
        }
        KeyCode::Right if app.overlay_selection == options + 3 => {
            app.appearance_draft.animations = app.appearance_draft.animations.next()
        }
        KeyCode::Enter | KeyCode::Char(' ') if app.overlay_selection == options + 3 => app
            .open_select(
                crate::app::SelectKind::Animation,
                Overlay::Appearance,
                app.overlay_selection,
            ),
        KeyCode::Left if app.overlay_selection == options + 4 => {
            app.appearance_draft.icon_style = app.appearance_draft.icon_style.previous()
        }
        KeyCode::Right if app.overlay_selection == options + 4 => {
            app.appearance_draft.icon_style = app.appearance_draft.icon_style.next()
        }
        KeyCode::Enter | KeyCode::Char(' ') if app.overlay_selection == options + 4 => app
            .open_select(
                crate::app::SelectKind::IconStyle,
                Overlay::Appearance,
                app.overlay_selection,
            ),
        KeyCode::Left if app.overlay_selection == options + 2 => {
            app.appearance_draft.cost_currency = app.appearance_draft.cost_currency.previous()
        }
        KeyCode::Right if app.overlay_selection == options + 2 => {
            app.appearance_draft.cost_currency = app.appearance_draft.cost_currency.next()
        }
        KeyCode::Enter | KeyCode::Char(' ') if app.overlay_selection == options + 2 => app
            .open_select(
                crate::app::SelectKind::CostCurrency,
                Overlay::Appearance,
                app.overlay_selection,
            ),
        KeyCode::Enter => {
            app.overlay_selection = if app.overlay_selection == color_count {
                options
            } else {
                (app.overlay_selection + 1).min(last)
            }
        }
        KeyCode::Backspace if color_index.is_some() => {
            let index = color_index.unwrap();
            let mut value = app.appearance_draft.values()[index].to_string();
            value.pop();
            app.appearance_draft.set(index, value);
        }
        KeyCode::Delete if color_index.is_some() => app
            .appearance_draft
            .set(color_index.unwrap(), String::new()),
        KeyCode::Char(c)
            if color_index.is_some() && !control && (c.is_ascii_hexdigit() || c == '#') =>
        {
            let index = color_index.unwrap();
            let mut value = app.appearance_draft.values()[index].to_string();
            if value.len() >= 7 {
                value.clear();
            }
            value.push(c.to_ascii_uppercase());
            app.appearance_draft.set(index, value);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn work_tool_detail_keyboard_switches_sections_scrolls_and_closes() {
        let mut app = App::default();
        app.open_work_tool_detail("call-1".into());
        handle_overlay(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.work_tool_detail_section, 1);
        handle_overlay(
            &mut app,
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
        );
        assert_eq!(app.work_tool_result_scroll, 6);
        handle_overlay(&mut app, KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(app.work_tool_result_scroll, 0);
        handle_overlay(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.work_tool_detail_id.is_none());
    }

    #[test]
    fn model_switch_waits_for_active_turn_and_keeps_history() {
        let mut app = App::default();
        app.models = vec!["codex/model".into()];
        app.tool_models.insert("codex/model".into());
        app.model_picker_target = ModelPickerTarget::QuickChat;
        app.pending_since = Some(std::time::Instant::now());
        let old = app.chat().model.clone();
        handle_models(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.chat().model, old);
        app.pending_since = None;
        app.chats[0]
            .api_messages
            .push(serde_json::json!({"role":"user","content":"history"}));
        handle_models(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.chat().model, "codex/model");
        assert_eq!(app.chat().api_messages[0]["content"], "history");
        handle_api_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        assert!(app.codex_logout_pending);
    }
    use super::*;
    #[test]
    fn preset_editor_returns_from_model_to_prompt_navigation() {
        let mut app = App::default();
        app.begin_new_preset();
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.overlay, Overlay::Models);
        handle_models(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.preset_field, 2);
        assert!(app.preset_editing);
    }
    #[test]
    fn preset_memory_selector_cycles_without_entering_text_editing() {
        let mut app = App::default();
        app.begin_new_preset();
        app.preset_field = 4;
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.overlay, Overlay::Select);
        handle_select(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        handle_select(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.preset_draft.memory_access,
            crate::app::MemoryAccess::Medium
        );
        assert!(!app.preset_editing);
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(
            app.preset_draft.memory_access,
            crate::app::MemoryAccess::Low
        );
    }

    #[test]
    fn cancelling_select_restores_parent_focus_and_clears_state() {
        let mut app = App::default();
        app.overlay = Overlay::Appearance;
        app.overlay_selection = 3;
        app.open_select(crate::app::SelectKind::CostCurrency, Overlay::Appearance, 3);
        handle_select(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        handle_select(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.overlay, Overlay::Appearance);
        assert_eq!(app.overlay_selection, 3);
        assert!(app.select.is_none());
        assert_eq!(
            app.appearance_draft.cost_currency,
            crate::theme::CostCurrency::Usd
        );
    }
    #[test]
    fn quick_preset_pin_becomes_new_chat_preset() {
        let mut app = App::default();
        let mut first = crate::app::Preset::blank();
        first.name = "First".into();
        let mut pinned = crate::app::Preset::blank();
        pinned.name = "Pinned".into();
        let pinned_id = pinned.id;
        app.presets = vec![first, pinned];
        app.overlay = Overlay::QuickPreset;
        app.overlay_selection = 2;
        handle_quick_preset(
            &mut app,
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
        );
        assert_eq!(app.default_preset, Some(pinned_id));
        app.new_chat();
        assert_eq!(app.chat().preset_id, Some(pinned_id));
    }
    #[test]
    fn chat_control_shortcuts_update_supported_options() {
        let mut app = App::default();
        let model = app.chat().model.clone();
        app.reasoning_models.insert(model);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.overlay, Overlay::Select);
        handle_select(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        handle_select(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.chat().reasoning_mode, crate::app::ReasoningMode::Off);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        );
        assert!(!app.chat().web_search_enabled);
        assert!(app.theme_config.work_activity_panel);
        app.chats[0].work_mode = true;
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        );
        assert!(!app.theme_config.work_activity_panel);
    }
    #[test]
    fn control_backspace_edits_instead_of_interrupting() {
        let mut app = App {
            pending_since: Some(std::time::Instant::now()),
            ..App::default()
        };
        for character in "remove me".chars() {
            app.insert(character);
        }
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
        );
        assert!(!app.cancel_pending);
        assert_eq!(app.input_text(), "remove ");
        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.cancel_pending);
    }
    #[test]
    fn escape_stops_computer_control_even_when_an_overlay_is_open() {
        let mut app = App {
            overlay: Overlay::Settings,
            ..App::default()
        };
        let session = std::sync::Arc::new(std::sync::Mutex::new(
            crate::computer::ComputerSession::test_session(),
        ));
        let cancelled = session.lock().unwrap().cancellation_flag();
        let _registration =
            crate::computer::register_session(&app.active_chat_id().to_string(), &session);
        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(cancelled.load(std::sync::atomic::Ordering::SeqCst));
    }
    #[test]
    fn control_c_opens_quick_model_picker_and_changes_current_chat() {
        let mut app = App::default();
        app.models = vec!["example/a".into(), "example/b".into()];
        app.tool_models.extend(app.models.iter().cloned());
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.overlay, Overlay::Models);
        assert_eq!(app.model_picker_target, ModelPickerTarget::QuickChat);
        handle_models(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        handle_models(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.chat().model, "example/b");
        assert_eq!(app.overlay, Overlay::None);
    }

    #[test]
    fn control_c_interrupts_instead_of_opening_picker_while_streaming() {
        let mut app = App {
            pending_since: Some(std::time::Instant::now()),
            ..App::default()
        };
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        );
        assert!(app.cancel_pending);
        assert_eq!(app.overlay, Overlay::None);
    }
    #[test]
    fn arrow_keys_adjust_numeric_settings_with_bounds() {
        let mut app = App::default();

        app.recall_field = 5;
        app.recall_draft.compaction_start_percent = 65;
        handle_recall(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.recall_draft.compaction_start_percent, 66);
        handle_recall(&mut app, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.recall_draft.compaction_start_percent, 65);

        app.preset_field = 3;
        app.preset_draft.max_tool_rounds = 1;
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.preset_draft.max_tool_rounds, 1);
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.preset_draft.max_tool_rounds, 2);

        app.memory_field = 5;
        app.memory_draft.importance = 10;
        handle_memory_edit(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.memory_draft.importance, 10);
        handle_memory_edit(&mut app, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.memory_draft.importance, 9);
    }

    #[test]
    fn conversation_search_requires_control_for_actions_and_filters_by_mode() {
        let mut app = App::default();
        let mut work = app.chat().clone();
        work.id = uuid::Uuid::new_v4();
        work.title = "Work project".into();
        work.work_mode = true;
        app.chats.push(work);
        app.overlay = Overlay::Chats;

        handle_overlay(
            &mut app,
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        );
        handle_overlay(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert_eq!(app.conversation_query.iter().collect::<String>(), "rd");
        assert_eq!(app.overlay, Overlay::Chats);
        app.conversation_query.clear();

        handle_overlay(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.filtered_chat_indices().len(), 1);
        assert!(
            app.filtered_chat_indices()
                .iter()
                .all(|index| !app.chats[*index].work_mode)
        );
        handle_overlay(
            &mut app,
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.filtered_chat_indices().len(), 1);
        assert!(
            app.filtered_chat_indices()
                .iter()
                .all(|index| app.chats[*index].work_mode)
        );
    }

    #[test]
    fn plain_d_is_memory_search_text_not_delete() {
        let mut app = App::default();
        app.overlay = Overlay::Memories;
        handle_memories(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert_eq!(app.memory_query.iter().collect::<String>(), "d");
    }
    #[test]
    fn memory_search_supports_word_selection_and_replacement() {
        let mut app = App::default();
        app.overlay = Overlay::Memories;
        app.memory_query = "cranky likes carrots".chars().collect();
        app.memory_query_cursor = app.memory_query.len();
        handle_memories(
            &mut app,
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL | KeyModifiers::SHIFT),
        );
        handle_memories(
            &mut app,
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL | KeyModifiers::SHIFT),
        );
        assert_eq!(app.memory_query_selection_range(), Some(7..20));
        handle_memories(
            &mut app,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        );
        assert_eq!(app.memory_query.iter().collect::<String>(), "cranky x");
        assert!(app.memory_query_selection_range().is_none());
    }
    #[test]
    fn memory_shortcuts_use_enter_and_control_n() {
        let mut app = App::default();
        let mut memory = app.memory_draft.clone();
        memory.id = "shortcut-memory".into();
        memory.content = "Shortcut memory".into();
        app.memories.push(memory);
        app.overlay = Overlay::Memories;
        app.select_memory(0, false);

        handle_memories(
            &mut app,
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.overlay, Overlay::Memories);
        handle_memories(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.overlay, Overlay::MemoryEdit);
        assert_eq!(app.editing_memory.as_deref(), Some("shortcut-memory"));

        app.overlay = Overlay::Memories;
        handle_memories(
            &mut app,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.overlay, Overlay::MemoryEdit);
        assert!(app.editing_memory.is_none());
    }
    #[test]
    fn memory_scrolling_does_not_change_selection_and_clicks_can_double() {
        let mut app = App::default();
        for index in 0..12 {
            let mut memory = app.memory_draft.clone();
            memory.id = format!("scroll-{index}");
            app.memories.push(memory);
        }
        app.select_memory(3, false);
        let selected = app.overlay_selection;
        app.scroll_memory_list(true, 4);
        app.scroll_memory_list(true, 4);
        assert_eq!(app.overlay_selection, selected);
        assert!(app.memory_selected);
        assert_eq!(app.memory_list_offset, 3);
        assert!(!app.register_memory_click(3));
        assert!(app.register_memory_click(3));
        app.clear_memory_selection();
        assert!(!app.memory_selected);
    }
    #[test]
    fn run_action_opens_confirmation_without_executing() {
        let mut app = App::default();
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: crate::app::Role::Assistant,
            body: "```bash\necho explicit\n```".into(),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        app.open_code_actions(0);
        app.code_action_selection = 2;
        handle_code_actions(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.overlay, Overlay::CodeRunConfirm);
        assert!(app.code_run_output.is_empty());
    }
    #[test]
    fn preset_prompt_uses_cursor_selection_and_word_editing() {
        let mut app = App::default();
        app.begin_new_preset();
        app.preset_field = 2;
        app.begin_preset_prompt_edit();
        for character in "first second".chars() {
            handle_preset_edit(
                &mut app,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        handle_preset_edit(
            &mut app,
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
        );
        assert_eq!(app.preset_prompt_cursor, 6);
        handle_preset_edit(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
        handle_preset_edit(
            &mut app,
            KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE),
        );
        assert_eq!(app.preset_draft.system_prompt, "first Xecond");
        handle_preset_edit(
            &mut app,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
        );
        assert_eq!(app.preset_draft.system_prompt, "first econd");
    }

    #[test]
    fn appearance_t_toggles_supported_transparent_colors() {
        let mut app = App::default();
        app.overlay = Overlay::Appearance;
        app.appearance_draft.theme = crate::theme::ThemeMode::Custom;
        app.overlay_selection = 1;
        handle_appearance(
            &mut app,
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        );
        assert_eq!(app.appearance_draft.background, "transparent");
        handle_appearance(
            &mut app,
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        );
        assert_eq!(
            app.appearance_draft.background,
            crate::theme::ThemeConfig::default().background
        );
    }
    #[test]
    fn appearance_can_toggle_the_work_activity_panel() {
        let mut app = App::default();
        app.overlay = Overlay::Appearance;
        app.overlay_selection = 3;
        assert!(app.appearance_draft.work_activity_panel);
        handle_appearance(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        );
        assert!(!app.appearance_draft.work_activity_panel);
    }

    #[test]
    fn appearance_can_toggle_chat_display_options() {
        let mut app = App::default();
        app.overlay = Overlay::Appearance;
        for index in [8, 9, 10, 11, 12] {
            app.overlay_selection = index;
            handle_appearance(
                &mut app,
                KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            );
        }
        assert!(!app.appearance_draft.show_message_costs);
        assert!(app.appearance_draft.user_messages_right);
        assert!(app.appearance_draft.message_info);
        assert!(!app.appearance_draft.show_conversation_modes);
        assert!(!app.appearance_draft.group_conversations_by_age);
    }
    #[test]
    fn settings_categories_and_preference_subpages_keep_navigation() {
        let mut app = App::default();
        app.overlay = Overlay::Settings;
        open_settings_category(&mut app, 3);
        assert_eq!(app.overlay, Overlay::Preferences);
        for (index, expected) in [
            (3, Overlay::SearchSettings),
            (4, Overlay::Recall),
            (5, Overlay::Keybinds),
        ] {
            app.overlay = Overlay::Preferences;
            app.overlay_selection = index;
            handle_preferences(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            assert_eq!(app.overlay, expected);
            handle_overlay(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            assert_eq!(app.overlay, Overlay::Preferences);
            assert_eq!(app.overlay_selection, index);
        }
        open_settings_category(&mut app, 5);
        assert_eq!(app.overlay, Overlay::Memories);
    }
    #[test]
    fn configured_global_binding_replaces_the_default() {
        let mut app = App::default();
        app.keybinds.bindings.insert(
            crate::keybind::Action::NewConversation,
            crate::keybind::Binding::new(crate::keybind::Key::Char('x'), true, false, false),
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.chats.len(), 1);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.chats.len(), 2);
    }
    #[test]
    fn control_arrows_switch_between_idea_drawer_and_composer() {
        let mut app = App::default();
        app.chats[0].idea_suggestions = vec![
            crate::app::IdeaSuggestion {
                title: "🔧 First idea".into(),
                prompt: "Work through the first idea in detail.".into(),
            },
            crate::app::IdeaSuggestion {
                title: "🧠 Second idea".into(),
                prompt: "Explore the second idea in detail.".into(),
            },
        ];
        handle_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
        assert!(app.idea_drawer_focused);
        handle_key(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.idea_selection, 1);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL),
        );
        assert!(!app.idea_drawer_focused);
        assert!(app.input.is_empty());
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL),
        );
        assert!(app.idea_drawer_focused);
        handle_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
        assert!(!app.idea_drawer_focused);
        app.chats[0].messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: crate::app::Role::User,
            body: "Started".into(),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        handle_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
        assert!(!app.idea_drawer_focused);
    }

    #[test]
    fn clicking_the_landing_model_uses_the_quick_model_picker() {
        let mut app = App::default();
        app.models = vec![app.chat().model.clone()];
        app.tool_models.insert(app.chat().model.clone());
        open_quick_model_picker(&mut app);
        assert_eq!(app.overlay, Overlay::Models);
        assert_eq!(app.model_picker_target, ModelPickerTarget::QuickChat);
        assert_eq!(app.overlay_selection, 0);
    }

    #[test]
    fn selecting_an_idea_inserts_its_prompt_instead_of_its_title() {
        let mut app = App::default();
        app.chats[0].idea_suggestions = vec![crate::app::IdeaSuggestion {
            title: "🔧 Better workflow".into(),
            prompt: "Help me design a better workflow for the current project.".into(),
        }];
        handle_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
        handle_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.input_text(),
            "Help me design a better workflow for the current project."
        );
        assert_ne!(app.input_text(), "🔧 Better workflow");
    }
    #[test]
    fn tab_toggles_sidebar_without_opening_conversation_overlay() {
        let mut app = App::default();
        handle_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(app.sidebar_open);
        assert_eq!(app.overlay, Overlay::None);
        handle_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(!app.sidebar_open);
        assert_eq!(app.overlay, Overlay::None);
    }
    #[test]
    fn quoting_selected_text_preserves_lines() {
        let mut app = App::default();
        app.selected_text = "first\nsecond".into();
        app.overlay_selection = 1;
        app.overlay = Overlay::TextActions;
        apply_text_action(&mut app);
        assert_eq!(app.input_text(), "> first\n> second");
        assert_eq!(app.overlay, Overlay::None);
    }

    #[test]
    fn conversation_context_menu_can_favourite_without_reordering() {
        let mut app = App::default();
        app.new_chat();
        let first = app.chats[0].id;
        app.conversation_actions_target = Some(1);
        app.overlay = Overlay::ConversationActions;
        run_conversation_action(&mut app, 2);
        assert!(app.chats[1].favorite);
        assert_eq!(app.chats[0].id, first);
    }

    #[test]
    fn dragged_text_selection_uses_terminal_columns_not_whole_rows() {
        let rows = vec![
            crate::ui::SelectableTextRow {
                rect: ratatui::layout::Rect::new(4, 2, 20, 1),
                text: "one 界 two".into(),
                message_index: 0,
            },
            crate::ui::SelectableTextRow {
                rect: ratatui::layout::Rect::new(4, 3, 20, 1),
                text: "three four".into(),
                message_index: 0,
            },
        ];
        assert_eq!(selected_display_text(&rows, (0, 4), (0, 6)), "界");
        assert_eq!(
            selected_display_text(&rows, (0, 4), (1, 5)),
            "界 two\nthree"
        );
    }

    #[test]
    fn double_click_selects_word_and_triple_click_selects_message() {
        let mut app = App::default();
        app.input = "hello world\nsecond line".chars().collect();
        app.submit();
        let rows = vec![
            crate::ui::SelectableTextRow {
                rect: ratatui::layout::Rect::new(2, 3, 20, 1),
                text: "  hello world".into(),
                message_index: 0,
            },
            crate::ui::SelectableTextRow {
                rect: ratatui::layout::Rect::new(2, 4, 20, 1),
                text: "  second line".into(),
                message_index: 0,
            },
        ];
        select_conversation_text_at_click(&mut app, &rows, 0, 4, 6, 3);
        assert!(app.selected_text.is_empty());
        select_conversation_text_at_click(&mut app, &rows, 0, 4, 6, 3);
        assert_eq!(app.selected_text, "hello");
        assert_eq!(app.text_selection_anchor, Some((0, 2)));
        assert_eq!(app.text_selection_current, Some((0, 7)));
        select_conversation_text_at_click(&mut app, &rows, 0, 4, 6, 3);
        assert_eq!(app.selected_text, "hello world\nsecond line");
        assert_eq!(app.text_selection_whole_message, Some(0));
    }

    #[test]
    fn word_selection_uses_display_columns_and_unicode_word_boundaries() {
        assert_eq!(word_display_range("  café 界", 5), Some((2, 6)));
        assert_eq!(word_display_range("  café 界", 7), Some((7, 9)));
        assert_eq!(word_display_range("  café 界", 6), None);
    }
    #[test]
    fn search_provider_changes_revoke_billing_and_fields_have_bounded_navigation() {
        let mut app = App {
            overlay: Overlay::SearchSettings,
            search_draft: crate::web::SearchConfig {
                allow_paid: true,
                ..Default::default()
            },
            ..Default::default()
        };
        handle_search_settings(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.search_draft.backend, crate::web::SearchBackend::Brave);
        assert!(!app.search_draft.allow_paid);
        app.search_field = 3;
        handle_search_settings(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.search_draft.allow_paid);
        for _ in 0..30 {
            handle_search_settings(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        assert_eq!(app.search_field, 13);
        handle_search_settings(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.search_draft.allow_paid);
        assert_eq!(app.overlay, Overlay::Preferences);
    }
    #[test]
    fn search_key_paste_is_private_and_escape_wipes_the_edit() {
        let mut app = App {
            overlay: Overlay::SearchSettings,
            search_field: 1,
            ..Default::default()
        };
        handle_search_settings(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        handle_paste(&mut app, " fixture-secret ");
        assert_eq!(
            app.secret_input.iter().collect::<String>(),
            "fixture-secret"
        );
        assert!(app.search_input.is_empty());
        assert!(!app.search_draft.allow_paid);
        handle_search_settings(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.secret_input.is_empty());
        assert!(!app.search_editing);
    }
}
