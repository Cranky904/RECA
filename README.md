# RECA

**Really Efficient Conversational Agent**: a voice-summoned personal computer assistant for Linux (NixOS + Hyprland).

Hold **Right Ctrl** and speak. A small frosted-glass pill listens while you talk. Your words are transcribed locally by Whisper, mostly while you still speak. When you let go, RECA's twinkling spark takes over, shows for a moment what it heard, and hands that to the agent. The agent is **Claude Code** itself, running on your own Claude login. If it has something to say, the answer appears in the same bubble, word by word as it's written, and stays until you click it away.

Release notes are in [`CHANGELOG.md`](CHANGELOG.md). RECA 1.x (the terminal chat app and `reca-bs`) is preserved at the `reca-1-tui-final` tag; [`keepsake.md`](keepsake.md) lists what is worth reviving from it.

## Requirements

- NixOS (the build uses `nix-shell`) and a Wayland compositor with layer-shell. Frosted glass and screenshots need Hyprland.
- Your user in the `input` group (RECA reads the hotkey from `/dev/input`, like NoKeyboard).
- `claude` (Claude Code) on `PATH` and signed in with `claude` once. No API key is needed.
- `grim` for screenshots, and a microphone.
- For the desktop tools: `wl-clipboard` (clipboard), `playerctl` (media), PipeWire's `wpctl`, `pw-dump` and `pw-play` (volume and sounds), and `busctl` (notifications). FluidSynth, a General MIDI soundfont, FFmpeg (Discord voice messages) and QtWebEngine (panels) come with the Nix build.
- A Vulkan GPU is strongly recommended for transcription (it falls back to the CPU otherwise).

## Build and run

```sh
./run.sh download-models   # builds, then fetches Whisper large-v3-turbo + Silero VAD (skipped if NoKeyboard's are present)
./run.sh                   # builds and runs the assistant in the foreground
./run.sh install-service   # builds, then installs and starts a systemd user service
```

To use `reca toggle`, `reca triggers` and so on from any terminal, link the build into your PATH once (a symlink keeps following rebuilds):

```sh
ln -sf "$PWD/target/release/reca" ~/.cargo/bin/reca
```

RECA's first start after a build is slow while Vulkan compiles its shaders; after that, 10 seconds of speech take about half a second on an RTX 3060.

## Using it

| Gesture | Effect |
| --- | --- |
| Hold the hotkey, speak, release | Send the request |
| Tap the hotkey | Hands-free recording (blue edge); press again to send |
| Hotkey + another key | Treated as a normal shortcut; the recording is discarded |
| Hold the hotkey while RECA works | Add a follow-up |
| Double-tap the hotkey while RECA works | Cancel the task, also one it goes on with by itself after a job in the background |
| Click the bubble | Dismiss the reply (an earlier one you have not read yet comes back) |
| Scroll over the bubble | Read the rest of a long reply |

Spoken requests tell the agent which window was focused, and if you highlighted text in the last two minutes, they carry that too. So you can select a paragraph and say "translate this" or "explain this error" without a screenshot. Selections in password managers are never sent, and neither are passwords you copy from one (RECA honours the hint KeePassXC and others put on the clipboard).

A few commands that mean exactly one thing don't need the agent, so they take effect almost at once: "pause", "resume", "next song", "previous song", "mute", "unmute", "mute my mic", "volume up", "volume down" and "volume 40 percent". RECA leaves them to the agent when no player is running, while it works on something, or after it asked you a question.

While RECA works, a small badge on the circle's edge shows which tool it is using: web, shell, files, screenshot, mouse and keyboard, panels, music and so on.

From a terminal or a Hyprland bind:

```sh
reca toggle            # start/finish hands-free recording
reca cancel            # cancel the recording and the current task
reca ask open my downloads folder   # send text as if spoken
reca screenshot -o shot.jpg         # capture the way the agent does
reca triggers                       # what the agent has set itself to react to
reca quit
```

## Discord

RECA can take direct messages through your own Discord bot. It's online while RECA runs.

1. In the [Discord Developer Portal](https://discord.com/developers/applications), create an application. Under **Installation**, set **Install Link** to **None**; under **Bot**, turn **Public Bot** off. It needs none of the privileged intents.
2. Under **OAuth2 → URL Generator**, tick `bot`, then **Send Messages**, **Attach Files** and **Read Message History**. Open the link and add the bot to a private server. Everyone who should DM it must share a server with it.
3. Under **Bot**, reset the token, run `reca discord-token` and paste it. RECA connects right away.
4. Put your user ID in `~/.config/reca/config.toml` (Discord: **Settings → Advanced → Developer Mode**, then right-click your name → **Copy User ID**):

```toml
[discord]
owner = 123456789012345678     # you: full access, and where "send me …" goes
friend_messages_per_day = 15

[discord.users]
234567890123456789 = "friend"
345678901234567890 = "admin"   # an alt of yours
456789012345678901 = "block"   # not even forwarded
```

| Access | What they get |
| --- | --- |
| not listed, or `"ignore"` | No reply. What they write is forwarded to your DMs, word for word; Claude never sees it |
| `"block"` | Nothing: the message is dropped unread |
| `"friend"` | Their own chat with web browsing and pictures. No shell, files, desktop, memory or other conversations, and no pages on your home network |
| `"admin"` | Everything you can do, in your conversation |

An admin runs commands as you, so whoever gets into that Discord account gets into your computer. Turn on two-factor authentication for it. Risky shell commands can't be approved from Discord: they are refused there, unless you set `agent.ask_before_risky = false`, which lets them through everywhere.

> [!WARNING]
> [Anthropic's consumer terms](https://www.anthropic.com/legal/consumer-terms) forbid making your Claude account available to anyone else, and `"friend"` or `"admin"` access for another person does that. It can get your account suspended. Sending people things yourself through RECA is different: you are the one using it.

**Friends** use your Claude limits, and pages they open are fetched from your internet connection. Claude Code tells the model your account's email address, so friends' chats run separately on a token that doesn't carry it: run `claude setup-token`, then `reca friends-token` and paste the result.

You can have RECA message **anyone who has written to it** ("send Bob a picture of a red panda", "tell @bob I'm on my way"), or answer by using Discord's Reply on a forwarded message. If a display name fits several people, RECA asks which one. Someone who floods the bot is skipped after 30 messages in 10 minutes. It's fair to tell people that a person reads what they send, for example in the bot's description.

DM "stop" to cancel your request. Files you send are kept in `~/.local/share/reca/discord-files` for a week.

## The agent

RECA runs one long-lived `claude -p` process in stream-json mode with:

- **Built-in tools:** Bash, Read (including images), Write, Edit, Glob, Grep, WebSearch, WebFetch, and Agent for subagents.
- **RECA's own MCP tools** (`reca mcp`):
  - `screenshot`: the focused monitor, any window, a region, the area around the cursor, or all monitors. It goes straight from `grim` to a downscaled JPEG in about 50 ms.
  - `desktop_status`: one cheap overview of the time, focused window, media, volume, clipboard, battery and open panels.
  - `windows` and `window` for **window control** without screenshots: list, focus, close, float, tile, pin, fullscreen, move, resize, center, send to a workspace, switch workspace.
  - `media` and `volume`: play, pause, skip and "what's playing" for any MPRIS player, plus master, microphone and per-app volume ("set my master volume to 75%", "pause the video").
  - `clipboard_get` and `clipboard_set`: read text or images from the clipboard, put text or files (images too) on it.
  - `discord_send`: text, files and pictures to your Discord DMs, or to someone you listed.
  - `notify`: desktop notifications that stay in the notification center, handy for reminders.
  - `play_music` and `stop_sound`: the agent writes a small score (instruments, chords, drums, General MIDI sound effects), FluidSynth renders it, and it plays. It can also be saved as `.mid` or `.wav`.
  - `panel`, `close_panel` and `list_panels` for **floating panels**: windows the agent fills with its own HTML (notes, timers, checklists, images with arrows drawn over them, small dashboards). Several can be open at once. They always float, don't steal focus, can be pinned to every workspace, and get RECA's frosted look unless the agent styles them itself. Buttons can run a command the agent declared (a risky one asks for your OK like any other), send RECA a request, start listening, or answer a question the agent is waiting on. What a panel saves (ticked boxes, a note) is still there the next time.
  - `key`, `type_text` and `mouse` for **computer use**: chords, holds, any Unicode text, clicks, scrolling and drags through Wayland virtual input devices. Mouse coordinates are pixels of the latest screenshot, and `screenshot_after` checks the result in the same step. While the agent is in control, your cursor's outline turns blue, using a recoloured copy of your XCursor theme.
  - `set_trigger`, `list_triggers` and `delete_trigger` for **Intuition**: the agent wakes itself up at a time (once, daily, every N minutes) or on an event. Events can be a window opening, closing, gaining focus or changing title; a process starting or exiting; a shell command finishing or failing; a file or folder changing; a desktop notification; or an area of the screen changing or settling down after a change. Screen areas are watched locally from tiny frames every 2 seconds, so watching costs no Claude usage. Ask "remind me at 6", "when Steam opens, mute Discord" or "if a cargo build fails, look at why". Triggers fire every time unless you ask for a cooldown, things that happen at the same moment (a program starting ten processes) count as one, and an hourly cap (`intuition.max_per_hour`) keeps a noisy one from eating your limits. One-time reminders and daily triggers always fire, and when Claude is busy or can't be reached, RECA shows them itself after a minute. New files count once they're complete, so "tell me when my download is done" works. `reca triggers` lists them. Command triggers need the shell hook (`reca install-shell-hook` for fish).
  - `usage`: your Claude usage limits (5-hour and weekly windows, reset times, extra usage), from the report Claude Code sends with every request. The agent checks it only when you ask.
  - `get_settings`, `set_hotkey` and `set_model`, so you can just ask it to change the talk key or its model, down to the version ("switch to Sonnet 5.6"). A model is tried before it's saved, so a version your account or Claude Code can't use leaves the old one in place.
- **Its own home** at `~/.local/share/reca/home`, with a personal memory in `memory/` (indexed by `MEMORY.md`), separate from your other Claude Code projects. It can still reach your whole home directory.
- **Low usage of your Claude limits.** By default it runs Sonnet at low effort, and its toolset and persona are deliberately small. Replies are one short sentence, and a soft chime plays when one arrives. After an hour without requests RECA starts a fresh conversation, and memory carries over. Bigger jobs can go to a subagent on another model.

It runs with `bypassPermissions`, so most things happen without asking. It's told to move deleted files to the trash and to ask before anything irreversible. Risky shell commands wait for your OK in a panel showing the exact command: permanent deletes (deleting scratch files in `/tmp` doesn't count), wiping old Nix generations, sudo and other root commands, shutting down, suspending or logging out, unlocking the screen, killing processes RECA didn't start, and destructive git (force-push, `reset --hard`, `clean`, deleting branches). Anything but Allow denies the command: Deny, Esc, closing the panel, no answer within two minutes, or cancelling the task. The model is told not to work around a denial. The check runs as a Claude Code hook (`reca approve`) on shell commands, so it covers Python, Node.js, Perl or Ruby code right on the command line, but not what a script file in such a language deletes. Turn it off with `agent.ask_before_risky = false`, or set `agent.permission_mode` for Claude Code's own stricter modes.

## Settings

`~/.config/reca/config.toml` is created with comments on first start and reloaded automatically when it changes:

```toml
[hotkey]
keys = ["KEY_RIGHTCTRL"]      # evdev names; all held, the last one triggers
tap_to_latch = true

[speech]
model = "large-v3-turbo-q8_0"  # looked up in ~/.local/share/reca/models and NoKeyboard's folder
languages = ["en"]             # add more to auto-detect among them; [] means any language

[agent]
model = "sonnet"               # Claude Code's default version; or "sonnet 5.6", "opus 5.6", a full model ID
effort = "low"
fast_mode = false              # quicker replies, billed as extra usage on your Claude account
permission_mode = "bypassPermissions"
ask_before_risky = true        # approval panel for deletes, root, power/session, kills, destructive git
new_session_after_idle_minutes = 60

[computer]
enabled = true
blue_cursor = true
cursor_theme = "Bibata-Modern-Classic"   # your XCursor theme; a blue-outlined copy is generated
cursor_color = "#3B82F6"

[sound]
reply_chime = "~/Music/Sound Effects/reca-notification.mp3"   # "" for silence
chime_volume = 0.4
music_volume = 0.7
soundfont = ""                 # empty: the GeneralUser GS soundfont RECA was built with

[context]
window = true                  # tell the agent which window was focused when you spoke
selection_seconds = 120        # attach text highlighted this recently; 0 never does

[discord]
owner = ""                     # your Discord user ID; see "Discord" above
friend_messages_per_day = 15

[popup]
style = "classic"              # classic smoked midnight frost solid graphite obsidian slate mist
                               # liquid clear holo aurora grain starlight tide bubble shimmer
                               # ember retro lava prism fireflies
accent = "#3B82F6"             # spark, speaking glow, hands-free edge, badges, panel buttons
show_heard = true              # show for a moment what RECA heard
```

Logs go to stderr (or `journalctl --user -u reca -f` for the service), including how long each spoken request took and why. Set `RECA_DEBUG=1` for more timings, Whisper/Vulkan details and per-turn cost.

## Development

`./run.sh build` builds everything: the Rust daemon (`src/`), the Rune GPU popup (`reca-popup/`), and the QtWebEngine panel helper (`popup/`). The daemon drives both helpers over stdin and stdout. Then run `nix-shell --run 'cargo test --workspace'`.

To look at the popup without putting it on screen, build its preview mode into a separate target directory and render a scene to a PNG (software Vulkan works, so the GPU stays out of it):

```sh
nix-shell --run 'cargo build --release -p reca-popup --features preview --target-dir target/preview'
nix-shell --run 'RECA_POPUP_PREVIEW=1 RECA_PREVIEW_STYLE=liquid LD_LIBRARY_PATH=$RECA_POPUP_LD_LIBRARY_PATH \
  target/preview/release/reca-popup --scene reply --at 1.5 --snap reply.png'
```

`--list-scenes` lists the states; `--scene tour --frames 285 --fps 30 --out frames/` steps through every transition. `RECA_POPUP_FPS=1` makes a running popup print its frame rate.

| Module | Role |
| --- | --- |
| `hotkey.rs` | evdev push-to-talk (hold, tap-to-latch, modifier cancel, double tap) |
| `audio.rs` | Microphone capture (cpal), loudness, resampling |
| `transcribe.rs` | whisper.cpp (Vulkan), language auto-detection among the configured ones, VAD |
| `quick.rs` | Exact commands ("next song") that need no agent |
| `agent.rs` | The Claude Code process, sessions, cancel/resume, idle rotation |
| `mcp.rs`, `screenshot.rs` | RECA's MCP tools |
| `computer.rs`, `input.rs`, `cursor.rs` | Computer use: virtual keyboard/pointer, hand-back, blue cursor |
| `discord.rs`, `friends.rs`, `web.rs` | The Discord bot, friends' locked-down chats, downloads that stay off the home network |
| `intuition.rs` | Triggers: clock, Hyprland events, /proc, shell hook, file polling, dbus-monitor |
| `popup.rs`, `reca-popup/` | The frosted-glass overlay (Rune, Wayland layer-shell, WGSL) and its Markdown |
| `daemon.rs`, `ipc.rs`, `config.rs` | State machine, `reca toggle/ask/…`, settings |

Hotkey behaviour and speech cleanup follow phrolova's NoKeyboard, reimplemented in Rust.
