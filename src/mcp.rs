//! `reca mcp`: a small MCP server (JSON-RPC over stdio) that Claude Code
//! starts for RECA's own tools: screenshots, computer use (forwarded to the
//! daemon, which owns the input devices), windows, media, clipboard,
//! notifications, music, floating panels, Intuition, usage limits and RECA's
//! settings.
//! Tool errors are returned to the model as errors, never as success.

use crate::{
    approval, clipboard,
    config::{self, Config},
    ipc, media,
    screenshot::{self, Mapping, Target},
    usage, windows,
};
use std::sync::Mutex;

/// The most recent screenshot's mapping (mouse coordinates are given in that
/// image's pixels), and what to capture to look at the same thing again.
static LAST_SHOT: Mutex<Option<(Mapping, View)>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq)]
struct View {
    target: Target,
    monitor: Option<String>,
    max_size: u32,
}

impl View {
    async fn capture(self) -> Result<Value> {
        let shot = screenshot::capture(self.target, self.monitor.as_deref(), self.max_size).await?;
        if let Ok(mut last) = LAST_SHOT.lock() {
            *last = Some((shot.mapping, self));
        }
        Ok(json!([
            {
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(&shot.jpeg),
                "mimeType": "image/jpeg"
            },
            {"type": "text", "text": shot.description}
        ]))
    }
}
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    task::JoinSet,
};

/// `friend`: serve only what that friend's Discord chat may use.
pub async fn serve(friend: Option<u64>) -> Result<()> {
    answer(tokio::io::stdin(), tokio::io::stdout(), friend).await
}

/// Answers requests in order, so key presses and clicks stay in theirs. Only
/// a panel that waits for the user doesn't hold the others up.
async fn answer(
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
    friend: Option<u64>,
) -> Result<()> {
    let mut lines = BufReader::new(input).lines();
    let mut waiting = JoinSet::new();
    loop {
        let response = tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    // Claude Code is gone; what still waits ends too.
                    return Ok(());
                };
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(&line) {
                    Ok(request) if waits_for_the_user(&request) => {
                        waiting.spawn(handle(request, friend));
                        continue;
                    }
                    Ok(request) => handle(request, friend).await,
                    Err(error) => Some(json!({
                        "jsonrpc": "2.0", "id": null,
                        "error": {"code": -32700, "message": format!("parse error: {error}")}
                    })),
                }
            }
            Some(response) = waiting.join_next() => response?,
        };
        if let Some(response) = response {
            let mut bytes = serde_json::to_vec(&response)?;
            bytes.push(b'\n');
            output.write_all(&bytes).await?;
            output.flush().await?;
        }
    }
}

fn waits_for_the_user(request: &Value) -> bool {
    let params = &request["params"];
    request["method"] == "tools/call"
        && params["name"] == "panel"
        && params["arguments"]["wait_seconds"].as_f64().unwrap_or(0.0) > 0.0
}

async fn handle(request: Value, friend: Option<u64>) -> Option<Value> {
    let id = request.get("id").cloned()?; // Notifications get no response.
    let method = request["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": request["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "reca", "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": match friend {
            Some(_) => friend_tools(),
            None => offered_tools(),
        }})),
        "tools/call" => Ok(match friend {
            Some(user) => friend_call(user, &request["params"]).await,
            None => call(&request["params"]).await,
        }),
        _ => Err(json!({"code": -32601, "message": format!("unknown method {method}")})),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "screenshot",
            "description": "Capture the screen quickly and return it as an image. By default the focused monitor. Cheaper, sharper views of a part: target \"window\" (the active window, or the one named by window), \"region\" (x, y, width, height in desktop pixels) or \"cursor\" (an area around the mouse, width/height default 640x400). \"all\" covers every monitor. The mouse tool then takes x/y in this image's pixels.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "enum": ["monitor", "window", "region", "cursor", "all"], "default": "monitor"},
                    "monitor": {"type": "string", "description": "Monitor name (from hyprctl monitors) when target is monitor. Default: the focused one."},
                    "window": {"type": "string", "description": "For target window: a window's address, class or title (see the windows tool). Default: the active window."},
                    "x": {"type": "integer"},
                    "y": {"type": "integer"},
                    "width": {"type": "integer", "minimum": 16},
                    "height": {"type": "integer", "minimum": 16},
                    "max_size": {"type": "integer", "minimum": 256, "maximum": screenshot::LARGEST, "default": screenshot::DEFAULT_MAX_SIZE, "description": "Longest image side in pixels. Smaller is faster and cheaper; to read small text, capture a smaller region instead."}
                }
            }
        },
        {
            "name": "key",
            "description": "Press keys on the real keyboard of the focused window. A chord is modifiers plus one key joined by +, e.g. \"ctrl+shift+t\", \"alt+tab\", \"enter\", \"super\", \"f5\", \"ctrl+plus\". Several chords are pressed in order. action \"down\"/\"up\" holds or releases keys across calls (release everything you hold when done). To enter symbols or text use type_text, not shift+digit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keys": {"oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}, "maxItems": 50}], "description": "One chord or a list of chords to press in order."},
                    "action": {"type": "string", "enum": ["press", "down", "up"], "default": "press"},
                    "repeat": {"type": "integer", "minimum": 1, "maximum": 100, "default": 1},
                    "hold_ms": {"type": "integer", "minimum": 0, "maximum": 10000, "description": "How long each press is held (press only)."},
                    "screenshot_after": {"type": "boolean", "default": false, "description": "Return a fresh screenshot after the action (its size: max_size, by default as before)."}
                },
                "required": ["keys"]
            }
        },
        {
            "name": "type_text",
            "description": "Type text into the focused window as keystrokes. Any characters work (accents, emoji), regardless of keyboard layout. Newlines press Enter.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "maxLength": 5000},
                    "delay_ms": {"type": "integer", "minimum": 0, "maximum": 200, "default": 6, "description": "Pause between characters."},
                    "screenshot_after": {"type": "boolean", "default": false}
                },
                "required": ["text"]
            }
        },
        {
            "name": "mouse",
            "description": "Use the real mouse. x/y are pixels in the most recent screenshot image (take one first), or desktop coordinates with coordinates=\"desktop\". Actions: move, click, double_click, down/up (hold or release a button), scroll (scroll_x/scroll_y in wheel clicks, positive is right/down; x/y optional), drag (from x/y to to_x/to_y). modifiers are held during the action, e.g. [\"ctrl\"] for ctrl-click.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["move", "click", "double_click", "down", "up", "scroll", "drag"]},
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                    "to_x": {"type": "number"},
                    "to_y": {"type": "number"},
                    "button": {"type": "string", "enum": ["left", "right", "middle", "back", "forward"], "default": "left"},
                    "scroll_x": {"type": "integer", "minimum": -100, "maximum": 100},
                    "scroll_y": {"type": "integer", "minimum": -100, "maximum": 100},
                    "modifiers": {"type": "array", "items": {"type": "string", "enum": ["ctrl", "shift", "alt", "super", "altgr"]}},
                    "coordinates": {"type": "string", "enum": ["screenshot", "desktop"], "default": "screenshot"},
                    "screenshot_after": {"type": "boolean", "default": false}
                },
                "required": ["action"]
            }
        },
        {
            "name": "set_trigger",
            "description": "Intuition: set a trigger that wakes you up by yourself later, with instructions for your future self. Use it for reminders, scheduled jobs and reacting to events. The prompt must be self-contained (your conversation may have been restarted by then). Pass id to replace an existing trigger.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Short name, e.g. \"stretch reminder\"."},
                    "prompt": {"type": "string", "description": "What to do when it fires, e.g. \"Remind the user to stretch.\""},
                    "when": {
                        "type": "object",
                        "description": "One of: {type:\"time\", at:\"2026-12-20T18:30\" (local; fires once)} | {type:\"time\", daily:\"08:00\", days?:[\"mon\",\"fri\"]} | {type:\"time\", every_minutes:N (min 5)} | {type:\"window\", event:\"open\"|\"close\"|\"focus\"|\"title\", class?, title?} | {type:\"process\", name, event:\"start\"|\"exit\"} (name: the program or the script it runs) | {type:\"command\", match?, failed_only? (Ctrl+C doesn't count), min_duration_seconds?} (shell commands the user runs) | {type:\"file\", path, event:\"created\"|\"modified\"|\"deleted\"|\"any\"} (a file or a folder's entries; created: once it's complete, so finished downloads) | {type:\"notification\", app?, text?} | {type:\"screen\", event:\"change\"|\"still\", region?:\"monitor\"|\"monitor:<name>\"|\"window:<class or title>\"|\"x,y,w,h\", threshold_percent? (default 2), still_seconds? (default 5)} (watches pixels every 2 s without using your limits; \"still\" fires once an area that was changing settles, e.g. a download or render finishing; only what is visible on screen counts). Text fields are case-insensitive substrings; \"a|b\" matches either.",
                        "properties": {"type": {"type": "string", "enum": ["time", "window", "process", "command", "file", "notification", "screen"]}},
                        "required": ["type"]
                    },
                    "once": {"type": "boolean", "description": "Delete after firing once. Default: true for time.at, false otherwise."},
                    "cooldown_seconds": {"type": "integer", "minimum": 0, "description": "Ignore further events for this long after firing (default 0: fires every time). Only set it when the user wants fewer firings."},
                    "id": {"type": "string", "description": "Replace this existing trigger (its id or exact name)."}
                },
                "required": ["name", "prompt", "when"]
            }
        },
        {
            "name": "list_triggers",
            "description": "List your Intuition triggers with their ids, conditions, next firing time and instructions.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "delete_trigger",
            "description": "Delete one of your Intuition triggers by id (or exact name).",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}
        },
        {
            "name": "windows",
            "description": "List the open Hyprland windows (address, class, title, workspace, position, size, floating/pinned/fullscreen, which is focused) and the current workspace. Cheaper than a screenshot for anything about windows.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "window",
            "description": "Act on a window chosen by address (\"0x…\"), class:…, title:…, plain text matching class or title, or \"active\" (default). Actions: focus, close (asks it politely), float, tile, pin/unpin (on every workspace), fullscreen/exit_fullscreen, move (x, y desktop pixels), resize (width, height), center, to_workspace (workspace), and switch_workspace (workspace; no window needed). Moving or resizing floats the window first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["focus", "close", "float", "tile", "pin", "unpin", "fullscreen", "exit_fullscreen", "move", "resize", "center", "to_workspace", "switch_workspace"]},
                    "window": {"type": "string"},
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                    "width": {"type": "number"},
                    "height": {"type": "number"},
                    "workspace": {"type": ["integer", "string"]}
                },
                "required": ["action"]
            }
        },
        {
            "name": "desktop_status",
            "description": "One cheap overview: the time, focused window and workspace, media players and what they play, master volume, what is on the clipboard, battery, open panels and whether music is playing.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "media",
            "description": "Control media players (Spotify, browsers, mpv… over MPRIS). Actions: status (what is playing), play, pause, play_pause, stop, next, previous, seek (seconds, negative goes back). Without player: pause/stop pause everything playing and play resumes the most recently paused one. player is part of a player's name or of the playing title.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["status", "play", "pause", "play_pause", "stop", "next", "previous", "seek"], "default": "status"},
                    "player": {"type": "string"},
                    "seconds": {"type": "number"}
                }
            }
        },
        {
            "name": "volume",
            "description": "Read or change volume. target: \"master\" (default output), \"mic\", or an app's name (only apps currently playing sound). level sets a percentage (0-150), change adds or subtracts percentage points, mute is true, false or \"toggle\". With none of them it just reports the volume.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "default": "master"},
                    "level": {"type": "number", "minimum": 0, "maximum": 150},
                    "change": {"type": "number", "minimum": -150, "maximum": 150},
                    "mute": {"type": ["boolean", "string"]}
                }
            }
        },
        {
            "name": "clipboard_get",
            "description": "Read the clipboard: text (up to max_chars), a list of copied files, or an image (returned so you can see it; large ones are saved to a file to Read).",
            "inputSchema": {
                "type": "object",
                "properties": {"max_chars": {"type": "integer", "minimum": 100, "maximum": 50000, "default": 4000}}
            }
        },
        {
            "name": "clipboard_set",
            "description": "Put text on the clipboard, or a file's contents (images keep their type, e.g. a PNG pastes as an image). Give text or file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string"},
                    "file": {"type": "string", "description": "Path (~/ allowed)."},
                    "mime": {"type": "string", "description": "Override the type, e.g. text/html."}
                }
            }
        },
        {
            "name": "notify",
            "description": "Show a desktop notification that stays in the notification center, e.g. for reminders that should outlast your reply bubble.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string"},
                    "body": {"type": "string"},
                    "urgency": {"type": "string", "enum": ["low", "normal", "critical"], "default": "normal"},
                    "timeout_seconds": {"type": "number", "description": "0 keeps it until dismissed. Default: the notification daemon's."},
                    "icon": {"type": "string", "description": "Icon name or image path."}
                },
                "required": ["title"]
            }
        },
        {
            "name": "discord_send",
            "description": "Send a Discord DM with text, files or pictures from the web. By default it goes to whoever asked: the person DMing you, or the user themselves when they spoke. Discord renders Markdown. At most 10 files and 10 MB per message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string"},
                    "files": {"type": "array", "items": {"type": "string"}, "description": "Local paths (~/ allowed)."},
                    "image_urls": {"type": "array", "items": {"type": "string"}, "description": "Direct https links to picture files; they are downloaded and attached."},
                    "to": {"type": "string", "description": "Someone else: anyone who has messaged the bot or is listed in the settings, by display name, @username or user ID."}
                }
            }
        },
        {
            "name": "play_music",
            "description": "Compose and play music or sound effects through General MIDI (rendered with a soundfont; new music replaces what plays). score = {tempo: bpm (default 110), tracks: [{instrument: General MIDI name or 0-127 (e.g. acoustic_grand_piano, electric_piano_1, string_ensemble_1, choir_aahs, flute, trumpet, acoustic_guitar_nylon, electric_bass_finger, pad_warm, lead_square, music_box, marimba, fx_rain, seashore, bird_tweet, applause, helicopter), drums: true for percussion, volume 0-127, pan -64..63, velocity 1-127, notes: \"…\"}]}. notes are tokens played in sequence: C4/4 (quarter middle C), F#3/8. (dotted eighth), Bb4/8t (triplet), C4+E4+G4/2 (chord), r/4 (rest), 60/16 (MIDI number), !110 suffix for velocity; a token without /length reuses the last length; | is ignored. Drum names: kick, snare, clap, rim, hat, open_hat, pedal_hat, crash, ride, splash, tom_low, tom_mid, tom_high, cowbell, tambourine, shaker, conga, bongo_high, woodblock, triangle. Tracks play together from the start.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "score": {"type": "object"},
                    "save_as": {"type": "string", "description": "Also save as a .mid or .wav file."},
                    "play": {"type": "boolean", "default": true}
                },
                "required": ["score"]
            }
        },
        {
            "name": "stop_sound",
            "description": "Stop the music you are playing.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "panel",
            "description": "Open or update a floating panel: a window on the user's desktop that shows your HTML (Chromium, so CSS, SVG, canvas and scripts work). Several can be open at once; they always float and don't take focus. An HTML fragment gets RECA's frosted dark style (buttons, .primary, .card, .row, inputs) and its window shrinks to the content's height; a full document keeps its own style and exact size. The panel already is a padded, rounded glass card, so don't wrap everything in another card, border, background or outer padding; use .card only to group parts of a panel. Local images: <img src=\"file:///home/…\">. Draw over images with an absolutely positioned <svg> (arrows, circles, labels). Buttons: data-action=\"name\" runs one of the actions you declare ({run: shell command} | {ask: text sent to you as a request} | {listen: true} starts recording the user's voice | {close: true} | {reply: value}); data-reply=\"value\" answers you; <form> submits its fields and the clicked button as an answer; scripts can call reca.action(name), reca.reply(value), reca.close(). localStorage lasts, shared by all panels (checklists, notes). With wait_seconds the call waits for that answer (an ask-the-user dialog); answers arriving later reach you as a new message. Pass an existing id to replace its content, resize, move, pin or change actions; omitted fields keep their values.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "Your name for it (letters, digits, - _). New panels get one if omitted."},
                    "title": {"type": "string"},
                    "html": {"type": "string"},
                    "width": {"type": "integer", "minimum": 120, "maximum": 4000, "default": 420, "description": "Fit it to the content: a few words need about 240."},
                    "height": {"type": "integer", "minimum": 60, "maximum": 3000, "description": "The tallest a fragment may get before it scrolls (default 640), or a full document's exact height (default 300)."},
                    "position": {"type": "string", "enum": ["top_right", "top_left", "top", "bottom_right", "bottom_left", "bottom", "left", "right", "center", "cursor"], "default": "top_right"},
                    "x": {"type": "number", "description": "Desktop pixels (with y) instead of position."},
                    "y": {"type": "number"},
                    "pinned": {"type": "boolean", "description": "Show on every workspace. Default false."},
                    "focus": {"type": "boolean", "description": "Give it keyboard focus (for typing into it)."},
                    "actions": {"type": "object", "additionalProperties": {"type": "object"}},
                    "wait_seconds": {"type": "number", "minimum": 1, "maximum": 900}
                }
            }
        },
        {
            "name": "close_panel",
            "description": "Close a floating panel by id, or \"all\".",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}
        },
        {
            "name": "list_panels",
            "description": "List open floating panels with their ids, titles, sizes, positions and actions.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "usage",
            "description": "The user's Claude usage limits: how much of the 5-hour and weekly windows is used, when each resets, and whether extra usage is on. Use it when the user asks about their usage or limits.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "set_appearance",
            "description": "Change how RECA's popup looks: its surface style and/or accent colour. Use when the user asks. Applies right away.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "style": {"type": "string", "enum": config::STYLES, "description": "Plain: classic, smoked, midnight, frost, solid, graphite, obsidian, slate, mist. Glass: liquid, clear (no blur behind), holo (iridescent rim). Alive: aurora, grain, starlight, tide, bubble, shimmer, ember, retro, lava, prism, fireflies."},
                    "accent": {"type": "string", "description": "A colour like \"#22C55E\" for the spark, speaking glow and badges. RECA blue is #3B82F6."}
                }
            }
        },
        {
            "name": "get_settings",
            "description": "Show RECA's current settings (hotkey, speech, audio and agent model).",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "set_hotkey",
            "description": "Change the push-to-talk key chord. Keys are Linux evdev names such as KEY_RIGHTCTRL, KEY_RIGHTALT, KEY_F13, KEY_CAPSLOCK; all must be held and the last one triggers recording. Takes effect immediately.",
            "inputSchema": {
                "type": "object",
                "properties": {"keys": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 4}},
                "required": ["keys"]
            }
        },
        {
            "name": "set_model",
            "description": "Permanently change the Claude model RECA runs on or its version (and optionally its effort level). Use only when the user asks. The model is tried first and an error means nothing changed. Takes effect right after the current reply; the conversation continues.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "model": {"type": "string", "description": "A family alone (sonnet, opus, haiku) for the version Claude Code defaults to, which can be older than the newest; a specific version like \"sonnet 5.6\" when the user names one; or a full Claude model ID."},
                    "effort": {"type": "string", "enum": ["low", "medium", "high", "xhigh", "max"]}
                },
                "required": ["model"]
            }
        }
    ])
}

/// Tools that can be the last step of a task. The others are there for what
/// they return.
const FINISHING: [&str; 16] = [
    "key",
    "type_text",
    "mouse",
    "set_trigger",
    "delete_trigger",
    "window",
    "media",
    "volume",
    "clipboard_set",
    "notify",
    "discord_send",
    "play_music",
    "stop_sound",
    "panel",
    "close_panel",
    "set_appearance",
];

/// RECA's tools as Claude sees them: some take its final message along, which
/// saves the round it would need only for that (see `agent::final_words`).
fn offered_tools() -> Value {
    let mut tools = tools();
    for tool in tools.as_array_mut().into_iter().flatten() {
        if FINISHING.iter().any(|name| tool["name"] == *name) {
            tool["inputSchema"]["properties"]["reply"] = json!({
                "type": "string",
                "description": "Your final message, when this is the last step: see \"Finishing with a tool\"."
            });
        }
    }
    tools
}

fn friend_tools() -> Value {
    json!([{
        "name": "send_image",
        "description": "Send a picture from the web into this chat.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "Direct https link to a PNG, JPEG, GIF or WebP file."},
                "caption": {"type": "string"}
            },
            "required": ["url"]
        }
    }])
}

async fn friend_call(user: u64, params: &Value) -> Value {
    let result = match params["name"].as_str().unwrap_or_default() {
        "send_image" => ipc::discord(&json!({
            "op": "friend_image",
            "user": user,
            "url": params["arguments"]["url"],
            "caption": params["arguments"]["caption"],
        }))
        .await
        .map(|_| text("Sent.")),
        name => Err(anyhow!("unknown tool {name}")),
    };
    tool_result(result)
}

async fn call(params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    // The reply is for RECA's daemon, which sees it on its own.
    let mut arguments = params["arguments"].clone();
    if let Some(arguments) = arguments.as_object_mut() {
        arguments.remove("reply");
    }
    let arguments = &arguments;
    let result = match name {
        "screenshot" => screenshot_tool(arguments).await,
        "key" => {
            computer_tool(
                arguments,
                json!({"op": "keys"}),
                &["keys", "action", "repeat", "hold_ms"],
            )
            .await
        }
        "type_text" => computer_tool(arguments, json!({"op": "type"}), &["text", "delay_ms"]).await,
        "mouse" => mouse_tool(arguments).await,
        "windows" => windows::list().map(text),
        "window" => windows::act(arguments).map(text),
        "desktop_status" => desktop_status().await.map(text),
        "media" => media::media(arguments).await.map(text),
        "volume" => media::volume(arguments).await.map(text),
        "notify" => media::notify(arguments).await.map(text),
        "discord_send" => discord_send(arguments).await,
        "clipboard_get" => clipboard_get(arguments).await,
        "clipboard_set" => desktop_tool("clipboard_set", arguments)
            .await
            .map(|result| text(result["message"].as_str().unwrap_or("Copied."))),
        "play_music" => play_music(arguments).await,
        "stop_sound" => desktop_tool("stop_sound", arguments).await.map(|result| {
            text(if result["stopped"] == true {
                "Stopped."
            } else {
                "Nothing was playing."
            })
        }),
        "panel" => panel_tool(arguments).await,
        "close_panel" => desktop_tool("panel_close", arguments)
            .await
            .map(|result| text(format!("Closed {}.", result["closed"]))),
        "list_panels" => desktop_tool("panel_list", arguments).await.map(|result| {
            text(serde_json::to_string_pretty(&result["panels"]).unwrap_or_default())
        }),
        "set_trigger" => trigger_tool("set", arguments).await,
        "list_triggers" => trigger_tool("list", arguments).await,
        "delete_trigger" => trigger_tool("delete", arguments).await,
        "usage" => usage::report().map(text),
        "get_settings" => get_settings().map(text),
        "set_hotkey" => set_hotkey(arguments).map(text),
        "set_model" => set_model(arguments).await.map(text),
        "set_appearance" => set_appearance(arguments).map(text),
        _ => Err(anyhow!("unknown tool {name}")),
    };
    tool_result(result)
}

fn tool_result(result: Result<Value>) -> Value {
    match result {
        Ok(content) => json!({"content": content, "isError": false}),
        Err(error) => json!({"content": text(format!("{error:#}")), "isError": true}),
    }
}

fn text(message: impl Into<String>) -> Value {
    json!([{"type": "text", "text": message.into()}])
}

async fn screenshot_tool(arguments: &Value) -> Result<Value> {
    let size = |name: &str, default: u32| -> u32 {
        arguments[name]
            .as_u64()
            .map(|v| v.clamp(16, 8000) as u32)
            .unwrap_or(default)
    };
    let target = match arguments["target"].as_str().unwrap_or("monitor") {
        "monitor" => Target::Monitor,
        "window" => match arguments["window"]
            .as_str()
            .filter(|w| !w.trim().is_empty() && *w != "active")
        {
            // Another window: capture its rectangle.
            Some(selector) => {
                let client = windows::find(selector)?;
                windows::ensure_on_screen(&client)?;
                Target::Region {
                    x: client["at"][0].as_i64().unwrap_or(0),
                    y: client["at"][1].as_i64().unwrap_or(0),
                    width: client["size"][0].as_u64().unwrap_or(100).max(16) as u32,
                    height: client["size"][1].as_u64().unwrap_or(100).max(16) as u32,
                }
            }
            None => Target::Window,
        },
        "region" => {
            let (Some(x), Some(y)) = (arguments["x"].as_i64(), arguments["y"].as_i64()) else {
                bail!("target region needs x, y, width and height (desktop pixels)");
            };
            if arguments["width"].is_null() || arguments["height"].is_null() {
                bail!("target region needs x, y, width and height (desktop pixels)");
            }
            Target::Region {
                x,
                y,
                width: size("width", 0),
                height: size("height", 0),
            }
        }
        "cursor" => Target::Cursor {
            width: size("width", 640),
            height: size("height", 400),
        },
        "all" => Target::All,
        other => bail!("unknown target {other:?}; use monitor, window, region, cursor or all"),
    };
    let max_size = arguments["max_size"]
        .as_u64()
        .map(|size| size as u32)
        .unwrap_or(screenshot::DEFAULT_MAX_SIZE);
    let view = View {
        target,
        monitor: arguments["monitor"].as_str().map(str::to_owned),
        max_size,
    };
    view.capture().await
}

/// Forwards a computer-use request to the daemon, then optionally looks
/// again with a screenshot of the same kind as the last one.
async fn computer_tool(arguments: &Value, mut request: Value, fields: &[&str]) -> Result<Value> {
    for field in fields {
        if !arguments[*field].is_null() {
            request[*field] = arguments[*field].clone();
        }
    }
    let result = ipc::computer(&request).await?;
    let mut summary = String::from("Done.");
    if let Some([x, y]) = result["cursor"].as_array().map(Vec::as_slice) {
        summary.push_str(&format!(" Cursor at desktop {x},{y}."));
    }
    let held: Vec<String> = ["held_keys", "held_buttons"]
        .iter()
        .flat_map(|key| result[*key].as_array().cloned().unwrap_or_default())
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect();
    if !held.is_empty() {
        summary.push_str(&format!(" Still held down: {}.", held.join(", ")));
    }
    let mut content = vec![json!({"type": "text", "text": summary})];
    if arguments["screenshot_after"].as_bool() == Some(true) {
        // Give the application a moment to react.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let last = LAST_SHOT.lock().ok().and_then(|last| last.clone());
        let mut view = last.map_or(
            View {
                target: Target::Monitor,
                monitor: None,
                max_size: screenshot::DEFAULT_MAX_SIZE,
            },
            |(_, view)| view,
        );
        view.max_size = size_after(arguments, view.max_size);
        content.extend(look_again(view.capture().await));
    }
    Ok(Value::Array(content))
}

/// How large the picture after an action is: as asked for, or like the last
/// one. A larger one was for small text; a check doesn't need that.
fn size_after(arguments: &Value, last: u32) -> u32 {
    match arguments["max_size"].as_u64() {
        Some(size) => size.min(8000) as u32,
        None => last.min(screenshot::DEFAULT_MAX_SIZE),
    }
}

/// The picture after an action. When there is none (the window may be gone,
/// which can be the point), the action itself still worked: as an error, the
/// agent would do it again.
fn look_again(shot: Result<Value>) -> Vec<Value> {
    match shot {
        Ok(Value::Array(items)) => items,
        Ok(_) => Vec::new(),
        Err(error) => vec![json!({
            "type": "text",
            "text": format!("That worked, but there's no screenshot of it: {error:#}")
        })],
    }
}

async fn trigger_tool(op: &str, arguments: &Value) -> Result<Value> {
    let mut request = arguments.clone();
    if !request.is_object() {
        request = json!({});
    }
    request["op"] = json!(op);
    let result = ipc::intuition(&request).await?;
    let summary = match op {
        "list" => {
            let triggers = result["details"].as_array().cloned().unwrap_or_default();
            if triggers.is_empty() {
                "No triggers.".to_owned()
            } else {
                result["triggers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .zip(&triggers)
                    .map(|(line, details)| {
                        format!(
                            "- {}\n  instructions: {}",
                            line.as_str().unwrap_or_default(),
                            details["prompt"].as_str().unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "set" => {
            let mut text = format!("Set {}", result["trigger"].as_str().unwrap_or_default());
            if let Some(note) = result["note"].as_str() {
                text.push_str(&format!("\n{note}"));
            }
            text
        }
        _ => format!(
            "Deleted {}.",
            result["deleted"].as_str().unwrap_or_default()
        ),
    };
    Ok(text(summary))
}

async fn mouse_tool(arguments: &Value) -> Result<Value> {
    let mut request = json!({"op": "mouse"});
    for field in ["action", "button", "scroll_x", "scroll_y", "modifiers"] {
        if !arguments[field].is_null() {
            request[field] = arguments[field].clone();
        }
    }
    let desktop = arguments["coordinates"].as_str() == Some("desktop");
    let mapping = LAST_SHOT
        .lock()
        .ok()
        .and_then(|last| last.as_ref().map(|(mapping, _)| *mapping));
    // Only a drag goes anywhere else.
    let drag = arguments["action"].as_str() == Some("drag");
    let points = [("x", "y"), ("to_x", "to_y")];
    for (x, y) in points.into_iter().take(if drag { 2 } else { 1 }) {
        let (Some(px), Some(py)) = (arguments[x].as_f64(), arguments[y].as_f64()) else {
            if arguments[x].is_null() != arguments[y].is_null() {
                bail!("{x} and {y} must be given together");
            }
            continue;
        };
        let (dx, dy) = if desktop {
            (px, py)
        } else {
            let mapping = mapping.context(
                "take a screenshot first (x/y are pixels in it), or pass coordinates=\"desktop\"",
            )?;
            mapping.to_desktop(px, py)?
        };
        request[x] = json!(dx.round());
        request[y] = json!(dy.round());
    }
    computer_tool(arguments, request, &[]).await
}

async fn desktop_tool(op: &str, arguments: &Value) -> Result<Value> {
    let mut request = if arguments.is_object() {
        arguments.clone()
    } else {
        json!({})
    };
    request["op"] = json!(op);
    ipc::desktop(&request).await
}

async fn discord_send(arguments: &Value) -> Result<Value> {
    // The daemon runs in another directory, so it gets full paths.
    let files = arguments["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|file| {
            std::path::absolute(config::expand_home(file.trim()))
                .with_context(|| format!("invalid path {file:?}"))
        })
        .collect::<Result<Vec<_>>>()?;
    let result = ipc::discord(&json!({
        "op": "send",
        "to": arguments["to"],
        "text": arguments["text"],
        "files": files,
        "image_urls": arguments["image_urls"],
    }))
    .await?;
    let to = result["to"].as_str().unwrap_or_default();
    Ok(text(format!("Sent to {to}.")))
}

async fn clipboard_get(arguments: &Value) -> Result<Value> {
    let max_chars = arguments["max_chars"]
        .as_u64()
        .unwrap_or(4000)
        .clamp(100, 50_000) as usize;
    Ok(match clipboard::get(max_chars).await? {
        clipboard::Contents::Empty => text("The clipboard is empty."),
        clipboard::Contents::Secret => text(
            "The clipboard holds a password copied from a password manager. It stays private, \
             so it isn't shown; don't try to read it another way.",
        ),
        clipboard::Contents::Text {
            text: body,
            total_chars,
        } => {
            let mut message = body;
            if total_chars > max_chars {
                message.push_str(&format!(
                    "\n[… {} more characters not shown]",
                    total_chars - max_chars
                ));
            }
            text(message)
        }
        clipboard::Contents::Image { mime, bytes } => {
            if clipboard::too_big_to_inline(&bytes) {
                let extension = mime.rsplit('/').next().unwrap_or("png");
                let path = config::runtime_dir().join(format!("reca-clipboard.{extension}"));
                std::fs::write(&path, &bytes)
                    .with_context(|| format!("writing {}", path.display()))?;
                text(format!(
                    "The clipboard holds a large image ({} KiB); saved it to {} (Read it to look).",
                    bytes.len() / 1024,
                    path.display()
                ))
            } else {
                json!([
                    {
                        "type": "image",
                        "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
                        "mimeType": mime
                    },
                    {"type": "text", "text": "The clipboard holds this image."}
                ])
            }
        }
    })
}

async fn play_music(arguments: &Value) -> Result<Value> {
    let result = desktop_tool("music", arguments).await?;
    let mut message = if result["playing"] == true {
        format!(
            "Playing {} s of music ({}).",
            result["seconds"],
            result["soundfont"].as_str().unwrap_or("soundfont")
        )
    } else {
        format!("Rendered {} s of music.", result["seconds"])
    };
    if let Some(saved) = result["saved"].as_str() {
        message.push_str(&format!(" Saved {saved}."));
    }
    Ok(text(message))
}

async fn panel_tool(arguments: &Value) -> Result<Value> {
    // An approval is the user's to give.
    let id = arguments["id"].as_str().unwrap_or_default().trim();
    if id.starts_with(approval::PANEL_PREFIX) {
        bail!(
            "panels whose id starts with {:?} ask the user for approval; you can't change them",
            approval::PANEL_PREFIX
        );
    }
    let result = desktop_tool("panel_show", arguments).await?;
    Ok(text(panel_message(&result)))
}

fn panel_message(result: &Value) -> String {
    let id = result["id"].as_str().unwrap_or_default();
    let mut message = format!(
        "Panel {id:?} {} ({}x{}, {}{}).",
        if result["opened"] == true {
            "is open"
        } else {
            "updated"
        },
        result["size"][0],
        result["size"][1],
        result["position"]
            .as_str()
            .unwrap_or_default()
            .replace('_', " "),
        if result["pinned"] == true {
            ", pinned"
        } else {
            ""
        }
    );
    // `reca.reply()` without a value is an answer, too.
    if let Some(answer) = result.get("answer") {
        if answer["closed"] == true {
            message.push_str(" The user closed it without answering.");
        } else {
            message.push_str(&format!(" The user answered: {answer}"));
        }
    } else if result["timed_out"] == true {
        message
            .push_str(" No answer yet (it stays open; a later answer reaches you as a message).");
    }
    message
}

async fn desktop_status() -> Result<String> {
    let status = json!({"op": "status"});
    let mut lines = vec![format!(
        "Time: {}",
        chrono::Local::now().format("%A %Y-%m-%d %H:%M")
    )];
    // Each asks another program; together they take as long as the slowest.
    let (players, volume, clipboard, services) = tokio::join!(
        media::now_playing(),
        media::master_volume(),
        clipboard::preview(),
        ipc::desktop(&status),
    );
    match windows::find("active") {
        Ok(client) => lines.push(format!(
            "Focused window: {}",
            windows::describe(&client, client["address"].as_str())
        )),
        Err(_) => lines.push("Focused window: none".into()),
    }
    match players {
        Ok(players) if players.is_empty() => lines.push("Media: no players".into()),
        Ok(players) => lines.push(format!("Media: {}", players.join("; "))),
        Err(error) => lines.push(format!("Media: unavailable ({error:#})")),
    }
    match volume {
        Ok(volume) => lines.push(format!("Master volume: {volume}")),
        Err(error) => lines.push(format!("Master volume: unavailable ({error:#})")),
    }
    match clipboard {
        Ok(preview) => lines.push(format!("Clipboard: {preview}")),
        Err(error) => lines.push(format!("Clipboard: unavailable ({error:#})")),
    }
    if let Some(battery) = battery("/sys/class/power_supply".as_ref()) {
        lines.push(format!("Battery: {battery}"));
    }
    if let Ok(status) = services {
        lines.push(format!(
            "Panels open: {}; music playing: {}",
            status["panels"],
            if status["music_playing"] == true {
                "yes"
            } else {
                "no"
            }
        ));
    }
    Ok(lines.join("\n"))
}

/// The computer's batteries, and those of a wireless mouse or headset, which
/// Linux lists in the same place, with their names.
fn battery(supplies: &std::path::Path) -> Option<String> {
    let entries = std::fs::read_dir(supplies).ok()?;
    let batteries: Vec<String> = entries
        .flatten()
        .filter(|entry| {
            std::fs::read_to_string(entry.path().join("type")).is_ok_and(|t| t.trim() == "Battery")
        })
        .filter_map(|entry| {
            let read = |name: &str| std::fs::read_to_string(entry.path().join(name)).ok();
            let capacity = read("capacity")?;
            let status = read("status").unwrap_or_default().trim().to_lowercase();
            let charge = format!("{}% {status}", capacity.trim());
            let charge = charge.trim_end();
            if read("scope").is_none_or(|scope| scope.trim() != "Device") {
                return Some(charge.to_owned());
            }
            let name = read("model_name").filter(|name| !name.trim().is_empty());
            let name = name.map_or("a wireless device".into(), |name| name.trim().to_owned());
            Some(format!("{name} {charge}"))
        })
        .collect();
    (!batteries.is_empty()).then(|| batteries.join(", "))
}

fn get_settings() -> Result<String> {
    let path = config::config_path()?;
    let config = Config::load()?;
    let rendered = toml::to_string_pretty(&config).context("rendering settings")?;
    Ok(format!("Settings file: {}\n\n{rendered}", path.display()))
}

fn set_hotkey(arguments: &Value) -> Result<String> {
    let keys: Vec<String> = arguments["keys"]
        .as_array()
        .context("keys must be an array of key names")?
        .iter()
        .map(|key| {
            key.as_str()
                .map(str::to_owned)
                .context("key names must be strings")
        })
        .collect::<Result<_>>()?;
    let codes = config::parse_keys(&keys)?;
    let names: Vec<String> = codes.iter().map(|code| format!("{code:?}")).collect();
    let mut array = toml_edit::Array::new();
    for name in &names {
        array.push(name.as_str());
    }
    config::set_value("hotkey", "keys", toml_edit::value(array))?;
    Ok(format!("Push-to-talk is now {}.", names.join(" + ")))
}

/// Checks the model with Claude Code before saving it: RECA couldn't answer
/// at all (not even to change it back) on a model that doesn't work.
async fn set_model(arguments: &Value) -> Result<String> {
    let model = arguments["model"]
        .as_str()
        .map(config::model_id)
        .filter(|model| !model.is_empty())
        .context("model is required")?;
    if model.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("unknown model {model:?}; use a name like sonnet, \"sonnet 5.6\" or a full model ID");
    }
    let effort = arguments["effort"].as_str();
    if let Some(effort) = effort
        && !["low", "medium", "high", "xhigh", "max"].contains(&effort)
    {
        bail!("effort must be low, medium, high, xhigh or max");
    }
    let agent = Config::load()?.agent;
    let used = try_model(&agent.claude_path, &model)
        .await
        .with_context(|| format!("{model} doesn't work, so the model was not changed"))?;
    config::set_value("agent", "model", toml_edit::value(model))?;
    let mut message = format!("RECA will run on {used}");
    if let Some(effort) = effort {
        config::set_value("agent", "effort", toml_edit::value(effort))?;
        message.push_str(&format!(" with {effort} effort"));
    }
    message.push_str(" from the next reply on.");
    Ok(message)
}

/// Sends a minimal request to `model` and returns the ID that answered (an
/// alias like `sonnet` resolves to a specific version).
async fn try_model(claude_path: &str, model: &str) -> Result<String> {
    let request = tokio::process::Command::new(claude_path)
        .args(["-p", "--model", model, "--output-format", "json"])
        .args(["--effort", "low"])
        .args(["--setting-sources", "", "--tools", ""])
        .args(["--strict-mcp-config", "--no-session-persistence"])
        .args(["--system-prompt", "Reply with ok."])
        .arg("ok")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(60), request)
        .await
        .context("Claude Code didn't answer within a minute")?
        .with_context(|| format!("could not start Claude Code ({claude_path})"))?;
    model_used(&String::from_utf8_lossy(&output.stdout), model).with_context(|| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim().lines().last().unwrap_or("no details");
        format!("Claude Code reported: {detail}")
    })?
}

/// Reads `claude -p --output-format json`: the model that answered, the
/// request's error, or `None` when there is no result at all.
fn model_used(stdout: &str, requested: &str) -> Option<Result<String>> {
    let result = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value["type"] == "result")?;
    if result["is_error"] != false {
        let reason = result["result"].as_str().unwrap_or("the request failed");
        return Some(Err(anyhow!("{}", reason.trim())));
    }
    let used = result["modelUsage"]
        .as_object()
        .filter(|models| !models.contains_key(requested))
        .and_then(|models| models.keys().next())
        .map_or(requested, String::as_str);
    Some(Ok(used.to_owned()))
}

fn set_appearance(arguments: &Value) -> Result<String> {
    let style = arguments["style"].as_str().map(str::trim);
    let accent = arguments["accent"].as_str().map(str::trim);
    if style.is_none() && accent.is_none() {
        bail!("give a style, an accent, or both");
    }
    let mut changed = Vec::new();
    if let Some(style) = style {
        if !config::STYLES.contains(&style) {
            bail!(
                "unknown style {style:?}; choose one of {}",
                config::STYLES.join(", ")
            );
        }
        config::set_value("popup", "style", toml_edit::value(style))?;
        changed.push(format!("style {style}"));
    }
    if let Some(accent) = accent {
        if !config::is_hex_color(accent) {
            bail!("the accent must be a colour like #22C55E");
        }
        let accent = accent.to_uppercase();
        config::set_value("popup", "accent", toml_edit::value(accent.as_str()))?;
        changed.push(format!("accent {accent}"));
    }
    Ok(format!("The popup now uses {}.", changed.join(" and ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lists_tools_and_ignores_notifications() {
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let response = handle(list.clone(), None).await.unwrap();
        let names: Vec<&str> = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "screenshot",
                "key",
                "type_text",
                "mouse",
                "set_trigger",
                "list_triggers",
                "delete_trigger",
                "windows",
                "window",
                "desktop_status",
                "media",
                "volume",
                "clipboard_get",
                "clipboard_set",
                "notify",
                "discord_send",
                "play_music",
                "stop_sound",
                "panel",
                "close_panel",
                "list_panels",
                "usage",
                "set_appearance",
                "get_settings",
                "set_hotkey",
                "set_model"
            ]
        );
        assert!(
            handle(
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                None
            )
            .await
            .is_none()
        );

        let tools = response["result"]["tools"].as_array().unwrap();
        let takes_reply = |tool: &&Value| !tool["inputSchema"]["properties"]["reply"].is_null();
        assert_eq!(tools.iter().filter(takes_reply).count(), FINISHING.len());

        // A friend's chat has one tool, and can't call the others either.
        let response = handle(list, Some(7)).await.unwrap();
        let tools = response["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "send_image");
        for name in ["screenshot", "discord_send", "clipboard_get"] {
            let request = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": name, "arguments": {}}});
            let response = handle(request, Some(7)).await.unwrap();
            assert_eq!(response["result"]["isError"], true, "{name}");
        }
    }

    #[test]
    fn a_mouse_isnt_the_computers_battery() {
        let folder = std::env::temp_dir().join(format!("reca-power-{}", std::process::id()));
        let supply = |name: &str, fields: &[(&str, &str)]| {
            std::fs::create_dir_all(folder.join(name)).unwrap();
            for (field, value) in fields {
                std::fs::write(folder.join(name).join(field), format!("{value}\n")).unwrap();
            }
        };
        supply("AC", &[("type", "Mains")]);
        assert_eq!(battery(&folder), None);
        let mouse = [("type", "Battery"), ("scope", "Device"), ("capacity", "55")];
        supply("hidpp_battery_0", &mouse);
        assert_eq!(battery(&folder).unwrap(), "a wireless device 55%");
        supply(
            "hidpp_battery_0",
            &[("status", "Discharging"), ("model_name", "MX Master 3")],
        );
        assert_eq!(battery(&folder).unwrap(), "MX Master 3 55% discharging");
        std::fs::remove_dir_all(folder.join("hidpp_battery_0")).unwrap();
        supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "80"),
                ("status", "Charging"),
            ],
        );
        assert_eq!(battery(&folder).unwrap(), "80% charging");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn only_question_panels_wait_for_the_user() {
        let call = |name: &str, seconds: Value| {
            waits_for_the_user(&json!({"id": 1, "method": "tools/call", "params":
                {"name": name, "arguments": {"wait_seconds": seconds}}}))
        };
        assert!(call("panel", json!(60)));
        assert!(!call("panel", json!(0)));
        assert!(!call("panel", Value::Null));
        assert!(!call("key", json!(60)));
    }

    #[test]
    fn panels_tell_what_was_answered() {
        let said = |outcome: Value| {
            let mut result = json!({"id": "p1", "opened": true, "size": [300, 200],
                "position": "top_right", "pinned": false});
            for (key, value) in outcome.as_object().unwrap() {
                result[key] = value.clone();
            }
            let message = panel_message(&result);
            let start = "Panel \"p1\" is open (300x200, top right).";
            message.strip_prefix(start).unwrap().trim().to_owned()
        };
        assert_eq!(said(json!({})), "");
        assert_eq!(said(json!({"answer": null})), "The user answered: null");
        let form = json!({"answer": {"button": "Delete", "top": ["ham", "corn"]}});
        assert_eq!(
            said(form),
            r#"The user answered: {"button":"Delete","top":["ham","corn"]}"#
        );
        let closed = said(json!({"answer": {"closed": true}}));
        assert_eq!(closed, "The user closed it without answering.");
        assert!(said(json!({"timed_out": true})).starts_with("No answer yet"));
    }

    #[test]
    fn model_checks_report_the_version_or_the_error() {
        let ok = r#"{"type":"result","is_error":false,"result":"ok","modelUsage":{"claude-sonnet-5-5":{}}}"#;
        assert_eq!(
            model_used(ok, "sonnet").unwrap().unwrap(),
            "claude-sonnet-5-5"
        );
        let failed =
            r#"{"type":"result","is_error":true,"result":"No such model.","modelUsage":{}}"#;
        let error = model_used(failed, "claude-haiku-9").unwrap().unwrap_err();
        assert_eq!(error.to_string(), "No such model.");
        assert!(model_used("", "sonnet").is_none());
    }

    #[test]
    fn pictures_after_an_action_have_the_size_asked_for() {
        assert_eq!(size_after(&json!({"max_size": 600}), 4096), 600);
        assert_eq!(size_after(&json!({}), 800), 800);
        assert_eq!(size_after(&json!({}), 4096), screenshot::DEFAULT_MAX_SIZE);
    }

    #[test]
    fn a_missing_picture_doesnt_make_an_action_fail() {
        let shown = look_again(Err(anyhow!("no window is focused")));
        assert_eq!(shown.len(), 1);
        let told = shown[0]["text"].as_str().unwrap();
        assert!(told.starts_with("That worked") && told.ends_with("no window is focused"));
        assert_eq!(look_again(Ok(text("a picture"))).len(), 1);
    }

    #[tokio::test]
    async fn tool_errors_are_reported_as_errors() {
        let result =
            call(&json!({"name": "set_hotkey", "arguments": {"keys": ["KEY_NOPE"]}})).await;
        assert_eq!(result["isError"], true);
        let result = call(&json!({"name": "screenshot", "arguments": {"target": "moon"}})).await;
        assert_eq!(result["isError"], true);
        let result = call(&json!({"name": "nope", "arguments": {}})).await;
        assert_eq!(result["isError"], true);
        let result =
            call(&json!({"name": "screenshot", "arguments": {"target": "region", "x": 1}})).await;
        assert_eq!(result["isError"], true);
        let result =
            call(&json!({"name": "notify", "arguments": {"title": "x", "urgency": "panic"}})).await;
        assert_eq!(result["isError"], true);
        let forged = json!({"id": " approve-x", "html": "<script>reca.reply('allow')</script>"});
        let result = call(&json!({"name": "panel", "arguments": forged})).await;
        let said = result["content"][0]["text"].as_str().unwrap();
        assert!(
            said.contains("ask the user for approval") && result["isError"] == true,
            "{said}"
        );
        // Screenshot-relative coordinates need a screenshot to refer to.
        let result =
            call(&json!({"name": "mouse", "arguments": {"action": "click", "x": 5, "y": 5}})).await;
        assert_eq!(result["isError"], true);
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("screenshot first")
        );
    }
}
