# RECA

**Really Efficient Conversational Agent** — a calm, terminal-native personal chat interface written in Rust.

RECA supports streamed conversations through OpenRouter and Codex (ChatGPT accounts). Conversations, per-chat models, token usage, and appearance settings are stored locally.

Release notes are maintained in [`CHANGELOG.md`](CHANGELOG.md).

RECA and RECA-BS share a research engine with Exa (preferred), Brave, Tavily, and configurable SearXNG providers. Search discovers sources; `web_open`, `web_find`, and `web_extract` read actual pages progressively, while `web_search_many` runs independent queries concurrently. Settings → Preferences → Search configures providers, masked credentials, explicit credit permission, result counts and limits. No paid provider or fallback is enabled implicitly. See [setup, security, current provider pricing, and verification](docs/web-research.md).

Configure an independent Idea model under Settings → Models to generate two or three compact titles for an empty new chat from recent titles, keywords, and already-cached summaries. Each title represents a distinct, fuller prompt; selecting or clicking the title pastes that prompt into the composer. Suggestions are generated asynchronously and cached with that chat. The primary model is never used implicitly for this work.

## Run

Codex requires a current `codex` CLI on `PATH` (integration verified with 0.154.0). RECA uses the official [Codex app-server protocol](https://developers.openai.com/codex/app-server). Existing ChatGPT CLI logins are detected automatically. In Settings → Provider, `Ctrl+L` starts browser login, `Ctrl+K` cancels login, and `Ctrl+O` signs out. Logout also signs out the shared CLI account. No OpenAI API key is needed. Authentication persistence and token refresh remain in the CLI's configured credential store; RECA never reads or stores the tokens. A login URL is shown in the provider panel if a browser cannot be opened.

Choose a model marked **Codex** in the existing model picker. Models, reasoning efforts, and image support come from the CLI catalog. Both providers share RECA's tools, permissions, Work checklist, presets, memory, rendering, and conversation storage. Stop a running response before switching its model. Codex uses ephemeral app-server threads and reconstructs the next turn from RECA's stored roles and tool results; app-server handles its own context compaction, and RECA's configured summarizer remains available. Unsupported attachment types return an explicit error.

For Codex, Last and Conversation expenses show observed quota changes as `5h` and `w` percentages. The provider panel shows current percentages used and local reset times. `~` means approximate: these are differences between account-wide, potentially rounded snapshots, so concurrent CLI/app usage can affect them. Conversation usage sums the observed percentage-point changes, including available auxiliary usage. Missing data and turns crossing a quota reset show `—`; RECA does not invent a dollar cost or infer a percentage from token counts. Mixed-provider conversations retain their OpenRouter dollar total alongside Codex usage.

`cargo test` runs the offline protocol and regression tests. With an existing ChatGPT login, `cargo test live_cli_account_and_models -- --ignored` checks discovery and process cleanup; `cargo test live_cli_stream_tools_and_continuation -- --ignored` runs two small real turns, including a RECA tool call and continuation. Browser login and logout are exercised by the protocol tests without changing the developer's real account session.

```sh
cargo run --release
```

Use `Ctrl+/` or `F1` inside RECA to see the keyboard shortcuts. Tab toggles the conversation list, which can sit at the top, left, or right. New chat and search are at the start of the list, and Settings is at the end. Conversations can be grouped into Recents (activity within three days) and Older; Appearance controls the grouping and Chat/Work labels. Kitty is the primary target, but the application uses standard terminal capabilities and should work in other modern terminals too.

Global shortcuts can be changed under Settings → Preferences → Keybinds. RECA checks for conflicts before saving and keeps `F12` as a permanent recovery shortcut to the keybind editor, where individual bindings or the complete default set can be restored.

Conversation files are stored individually under the platform's local data directory (`~/.local/share/reca` on Linux). Theme settings live in the platform config directory (`~/.config/reca` on Linux). Writes use temporary files and atomic renames.

Add an OpenRouter key from `Ctrl+S` → Provider. RECA stores it separately in `~/.config/reca/credentials.json` with user-only permissions (`0600` on Unix), never in conversation files. Alternatively, launch RECA with `OPENROUTER_API_KEY` set; an environment key takes precedence over the stored credential.

Settings shows the remaining OpenRouter credit balance in the cost currency selected under Settings → Appearance. OpenRouter may require a management key for access to the account-wide credit balance.

Press `Ctrl+C` to quickly change the current conversation's model, or `Ctrl+M` to apply a preset. The model picker shows a relative five-dollar price bar and the average prompt/completion cost per million tokens from OpenRouter metadata. Create and manage named model/system-prompt presets under `Ctrl+S` → Presets; preset files live separately under `~/.config/reca/presets`.

Appearance supports the existing Unicode icons and an optional Nerd Font icon set. RECA enables Nerd Font selection only when the environment explicitly advertises support through `RECA_NERD_FONT`, `NERD_FONT`, or `NERD_FONT_VERSION`; a Kitty session by itself is not considered sufficient evidence. Set `RECA_NERD_FONT=1` when launching RECA if your configured terminal font is a Nerd Font.

Press `Ctrl+W` to toggle dedicated Work mode for the current conversation. Work mode requires a project directory (RECA prompts for one on first use), displays a `WORK` badge instead of `CHAT`, allows up to 64 tool-call rounds, and adds a workspace-scoped `run_command` tool. Commands show their exact text and working directory before approval; they can be allowed once, allowed for the current Work session, or denied. Privilege-escalation commands always require fresh approval. The workspace root and Work state are saved with the conversation, independently of presets.

Conversation recall uses titles and 5–15 generated keywords for fast local discovery. Recall settings provide Lazy (the default), Background, and Manual indexing modes. Lazy mode creates discovery metadata automatically but generates summaries only after a matching conversation is recalled; fresh summaries are cached and reused, while summaries are refreshed after the conversation grows. Search results stay compact until the model selects a conversation for deeper summary or message inspection.

Long-term memory is structured and local. Each active memory records its type, global/project/conversation scope, confidence, importance, lifecycle, retrieval and reinforcement metadata, and source conversation/message IDs. Prompt-time retrieval combines lexical matches, lightweight local semantic similarity, entities, scope, quality, recency, and use, then optionally asks a configured cheap reranker to choose a compact Memory Pack—or zero memories. Memory IDs let the model inspect provenance and progressively retrieve bounded original conversation messages when a short memory is not enough. Corrections supersede rather than erase old records; forgetting creates a tombstone so stale history cannot silently recreate rejected memories.

Configure independent Memory extractor and Memory reranker models under `Ctrl+S` → Models. With High memory access, extraction runs asynchronously after completed turns and considers only the latest real user/assistant turn, never injected memories, compacted context, or generated summaries. Leaving the extractor disabled makes memory fully manual; leaving the reranker unset uses the local hybrid ranker. Provider or memory failures never block the main chat response.

Filesystem tools are controlled per preset, default to disabled, and are available only while a conversation is in Work mode. Chat models can navigate directory names from the filesystem root without seeing file names or contents, then propose an in-conversation switch for a specific workspace. Clicking the proposal selects that directory and creates it when necessary. Low access provides file reading, directory listing, literal text search, and `view_image` for PNG, JPEG, and WebP files when the active model supports image input. Viewed files are validated inside the workspace and supplied to the model as real image inputs; tool results include path, format, dimensions, and size, while Work Activity identifies the viewed path and status. Medium adds create/edit/write operations with an interactive confirmation for every change (or an approval lasting for the Work conversation). High permits ordinary writes without prompts, but remains confined to the explicit Work workspace root. Paths are canonicalized to reject traversal and symlink escapes. File deletion is not exposed. Chat mode never displays internal tool-call activity.

Conversation recall uses a persistent SQLite index while keeping conversation JSON files authoritative. Configure a separate summarizer model, token-based chunk size, automatic indexing, and recall result limit under `Ctrl+S` → Preferences → Recall. Automatic indexing is off by default so no summarization model or cost is chosen implicitly. Press `R` in Recall settings to atomically rebuild the active conversation's chunk summaries and overview. Indexing runs in the background, retains original message IDs for bounded source retrieval, and records reported OpenRouter token usage and cost.

Model configuration under `Ctrl+S` → Models includes the chat's primary model, a multimedia fallback, recall summarizer, naming and idea models, and the optional memory extractor/reranker. They use the OpenRouter-backed model picker, which marks advertised vision, reasoning, and tool support. Attach workspace text/source files or PNG, JPEG, GIF, and WebP images with `Ctrl+A`, or paste an image directly from the system clipboard with `Ctrl+V`; `Ctrl+D` removes the last pending attachment. Clipboard pixels are cached as a referenced PNG in RECA's local attachment directory. Small text files are included with the turn, while large files use a bounded preview and progressive filesystem access. Image turns automatically route to a configured vision-capable fallback without changing the primary model.

In Kitty, RECA renders cached raster previews through the Kitty graphics protocol and refreshes placements with terminal redraws. Other terminals retain compact filename, dimensions, size, and media-type rows. Conversation files store attachment metadata and paths; inline image payloads are stripped from persisted API history.

Tool-capable models can compose music as validated Standard MIDI using structured notes, chords, tempo changes, General MIDI instruments, drums, velocities, and beat timing. FluidSynth renders the MIDI with a General MIDI SoundFont, while FFmpeg is used only when converting the rendered WAV to another requested export format. Set `RECA_SOUNDFONT` to an `.sf2` or `.sf3` file when a SoundFont is not installed in a standard system location. Chat conversations keep generated files in RECA's managed attachment storage and hide the internal music tool activity; Work conversations show the activity and can choose an output path inside the active workspace when filesystem access permits it. Successful outputs remain persistent inline audio boxes with play/pause and progress controls, played inside RECA through headless FFplay. FluidSynth, FFmpeg, FFprobe, and FFplay must be available on `PATH`.

## RECA-BS (RECA Bullshit)

`reca-bs` is a separate coding-agent binary. The original `reca` remains the
package's default binary (`cargo run --release`). Both use the same RECA modules;
RECA-BS reads existing settings/presets and OpenRouter credentials. Its persistent
agent sessions are separate from the original RECA chat database.

```sh
cargo build --release --bin reca-bs
cargo install --path . --bin reca-bs
reca-bs -c -r high -ds -no "Implement the next RECA-BS feature and test it"
reca-bs -c -wa -fno "Find and fix the failing tests"
reca-bs -c -fa -m gpt-6.1-sol "Implement and verify the requested change"
reca-bs -m anthropic/claude-sonnet-4.5 -no "Review and improve the parser"
reca-bs --backend mock --mock-script tests/fixtures/reca-bs-mock.json -no "Inspect RECA"
reca-bs -h
```

The example model IDs can be replaced with any model your provider account
supports. `-c` uses the **installed, authenticated Codex CLI**, including its
actual coding tools, patching, sandbox and agent loop. No OpenAI API key is
needed when the CLI is signed in. Without a model override, `-c` leaves model
selection to Codex unless the selected RECA preset pins a `codex/…` model.
Run `codex login` yourself if authentication is needed.

| Option | Behavior |
| --- | --- |
| `-m`, `--model` | Override the saved/preset model; `codex/` prefix selects Codex, other model IDs select OpenRouter unless backend explicitly selected |
| `-c`, `--codex` | Force installed Codex backend |
| `-r`, `--reasoning` | `default`, `none`/`off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`; selected model must support it |
| `-ds`, `--persist` | Request completion and increase default limits to 64 native rounds / 3600 seconds |
| `-fa`, `--full-access` | Allow host filesystem, unsandboxed commands, and computer use; desktop input still requires confirmation |
| `-wa`, `--workspace-only` | Enforce workspace isolation; conflicts with full access; also the default |
| `--computer-info` | Report dependencies without taking screenshots or sending input |
| `--new-session` | Start fresh; old sessions remain resumable |
| `-no`, `--concise` | Factual, concise progress on stderr |
| `-fno`, `--final-only` | Only final answer on stdout, with necessary diagnostics on stderr; overrides `-no` |
| `-C`, `--workspace` | Workspace root, default current directory |
| `--preset` | Existing RECA preset name or UUID |
| `--backend` | `codex`, `openrouter`, or `mock` |
| `--max-turns`, `--timeout` | Explicit round and wall-time limits |
| `-re`, `--resume` | Resume a suitable session; optional recency number or stable ID, followed by a prompt |
| `--sessions` | List saved sessions, newest first, with title, directory, age, backend, model and stable ID |
| `--compact` | Compact active/resumed context, optionally followed by a task |
| `-dw`, `--disable-web-search` | Disable backend web search and native URL retrieval for this invocation |
| `--shell-integration bash\|fish` | Print optional shell hooks for exact directory-transition tracking and prompt style |
| `--result-json` | Write final answer, backend, session ID, usage and round count to a new private file |
| `--debug`, `--verbose` | Show exact executed commands, fuller bounded output, and safe Codex settings; omit credentials and raw protocol frames |

Multi-character short options are normalized before clap parsing. `--` ends
normalization; use it for prompts starting with a hyphen. Tasks can be quoted or
supplied as several positional words. Ctrl+C cancels; Esc also cancels when a
terminal is attached. Cancellation terminates managed process groups, preserves
completed workspace edits, and restores terminal settings. Terminal effects
resize with the terminal and are disabled when stderr is redirected. `NO_COLOR`
disables styling. A Nerd Font renders `󱀝` correctly in Kitty and other terminals.
The renderer presents real command/tool events, syntax-highlighted source diffs,
search sources, and progress; it never invents terminal dialogue or test results.
Red/green diff markers distinguish removed/added lines. Known Nix PATH bootstrap
and shell wrapper noise is hidden only in the display; executed commands are
unchanged and `--debug` shows them exactly. Final answers are separate from progress.
Set `RECA_NERD_FONT=1` to enable `󱀝`; otherwise an animated Unicode fallback is used.

### Persistent sessions and resume

Consecutive commands in the same terminal/workspace reuse the same actual Codex
thread or complete OpenRouter history (including assistant tool requests, their
results, and provider reasoning details). Different shells start fresh. Changing
backend/model explicitly starts a fresh active session; old ones remain resumable.
`-re` filters candidates by the current workspace and any explicit backend; with
multiple candidates, a TTY shows an arrow/number selector (Enter accepts, Esc
cancels). Noninteractive `-re` chooses the newest suitable session. Explicit
numbers refer to the full `--sessions` list; stable UUIDs avoid recency changes.

```sh
reca-bs -c "Create the Rust parser"
reca-bs -c "Now add tests"               # same thread
reca-bs --sessions
reca-bs -re 2 "Continue fixing tests"    # saved agent working directory restored
reca-bs --resume=UUID --compact
reca-bs                                # interactive REPL
```

Resume validates that the saved canonical directory still exists and hasn't
become a symlink to another directory. It changes the **agent** working directory,
not the parent shell. Subsequent commands from that same invoking directory keep
the resumed agent workspace until a detected shell directory transition or explicit
backend/model change. Permission flags are never stored/restored: even a session
previously run with `-fa` defaults to workspace isolation on the next invocation.
Unavailable/corrupt context or a failed Codex thread resume is reported explicitly.
An unavailable active checkpoint starts fresh with a warning; explicit resume fails.

For reliable leave/re-enter detection, add one optional hook to your shell config:

```bash
# Bash (~/.bashrc)
source <(reca-bs --shell-integration bash)
```

```fish
# Fish (~/.config/fish/config.fish)
source (reca-bs --shell-integration fish | psub)
```

Bash hooks wrap `cd`, `pushd`, `popd` and append a prompt callback (existing
directory-command functions will be replaced). Fish observes changes to `PWD`.
They generate a new terminal identity each time a shell loads the integration,
invalidate the active binding on directory transitions, and capture your expanded
shell prompt for command/REPL presentation. Hooks do not read history or credentials.
`reca-bs-cd 2` optionally changes your shell to a saved session's validated workspace;
resume it separately with `-re 2`. Custom Bash code using `builtin cd` bypasses the
wrapper; the prompt callback catches its final directory, but not an unobserved
leave-and-return within one command. Source hooks once per shell.

Without hooks, Linux identifies the nearest shell by PID, process start time and
PTY; directory changes are detected **between RECA-BS invocations only**. A leave
and return without an intervening invocation cannot be detected by a child CLI.
On platforms without identifiable shells, invocations conservatively start fresh;
use hooks for automatic reuse, or explicit resume. `RECA_BS_TERMINAL_ID` and
`RECA_BS_DIRECTORY_EPOCH` can also be supplied by other shell integrations.

Local checkpoints use `$XDG_DATA_HOME/reca/bs` (platform data directory otherwise),
private 0700 directories/0600 files, atomic writes, size checks, and exclusive locks.
Retention keeps at most 200 checkpoints/64 MiB, plus currently locked sessions;
terminal bindings are limited to 512/1 MiB. Lock-file banks are bounded. Corrupt
records are skipped when listing. Completed tool results are checkpointed as they
arrive; interrupted unrecorded results become explicit errors, not invented success.
Codex owns its separate thread storage; pruning the RECA-BS index does not delete
Codex's externally managed history. No API keys or invocation permissions are
intentionally persisted; prompts/tool output may contain sensitive project data.

### Context, search, and interactive mode

The REPL supports multiline paste, Shift+Enter (Kitty keyboard protocol) or
Alt+Enter for newlines, ↑/↓ prompt history, `/compact`, `/status`, `/sessions`, `/help`, `/exit`.
Native prompt history is rebuilt from saved user messages. Ctrl+C/Esc cancels a
running turn without discarding completed edits or its last checkpoint.

Codex context usage comes from app-server token notifications when available.
Context notices appear only once at 25%, 50%, 75%, 90%, and 95% per compaction
cycle, including across CLI invocations. `/status` or `--stats` shows the latest
reported input usage on demand; `--stats` alone makes no model request. OpenRouter
reports the last request's actual input tokens, not cumulative turn usage or an
estimated history size. Its denominator is explicitly labeled as the configured
budget when the provider's context window is unavailable. Unreported usage stays
unavailable, and successful compaction clears the previous context snapshot.
Compaction uses the real `thread/compact/start` endpoint and waits for successful
completion; unsupported versions fail clearly. Automatic compaction is configured
through Codex's native token threshold. OpenRouter estimates context tokens from
text (~four characters/token); no provider-internal compaction is assumed. At the
configured token/byte threshold it makes a separate, tool-free summarization
request, keeping goals, decisions, paths, tool findings, errors and unfinished work,
plus recent exchanges verbatim. Summary calls use model credits. Empty/failed or
non-shrinking summaries retain the original context. Configure model-specific
limits yourself; the default token budget is a policy limit, not model discovery.

Search is on by default: Codex gets its native live web-search configuration;
OpenRouter gets RECA's existing real Bing search and HTTP URL tools with public-URL
validation, bounded responses, and source URLs in the model context. These tools
run in the host transport; command sandbox network restrictions remain unchanged.
`-dw` removes native schemas, rejects attempted calls, and sets Codex search to
disabled, including on resumed threads. Search availability/result quality depends
on the service/network; failures are real tool errors. Final-only mode omits routine
search progress but not required errors.

Configuration precedence: CLI → `~/.config/reca/bs.json` → selected/default RECA
preset and reasoning setting → backend defaults. No model is silently chosen
on the user's behalf for Codex; OpenRouter falls back to `openrouter/auto`.
An optional `bs.json` (platform config directory, respects `XDG_CONFIG_HOME`):

```json
{
  "backend": "codex",
  "reasoning": "high",
  "max_turns": 32,
  "timeout_seconds": 1800,
  "command_timeout_seconds": 120,
  "max_context_bytes": 524288,
  "context_tokens": 128000,
  "compact_threshold": 0.8,
  "keep_recent_turns": 3
}
```

Workspace isolation is a real boundary, not a working-directory convention.
Codex requires a current CLI with permission profiles (verified with 0.161.0).
RECA-BS supplies a restricted profile denying host reads, allowing minimal system
runtime paths and workspace writes, and disabling command networking, computer
use, child agents, MCP, apps, plugins and hooks. Codex keeps its Git and
policy-directory protections. An isolation probe must pass before a coding
session starts. The app-server thread response must also confirm the selected
profile before RECA-BS starts a turn. Auth and model requests remain owned by the host Codex process;
its tool subprocesses cannot read the auth file. This reuses RECA's
[Codex app-server RPC transport](https://developers.openai.com/codex/app-server)
with coding tools enabled and explicit named
[permission profiles](https://learn.chatgpt.com/docs/permissions).

Codex JSON-RPC failures retain their error code, message and diagnostic data;
credential fields are redacted when displayed. To inspect a startup failure:
`reca-bs -c --debug -no "Your task"`. On Linux the workspace backend normalizes
the host helper's `TMPDIR` to `/tmp`. This avoids a Codex/Bubblewrap failure loading
`AGENTS.md` when `nix-shell` supplies a nested temporary directory beneath denied
`/tmp`; tool access to host temporary files remains denied. A model omitted by
`-c` uses the installed Codex default, rather than an OpenRouter preset model.

Native commands use **Linux Bubblewrap** (`bwrap` on PATH), with a private PID,
mount and network namespace. They see the workspace, read-only system binaries
and libraries (including `/nix/store` on NixOS), a private scratch `/tmp`, and no
host home directory, desktop sockets, provider credentials or host network.
`.git` and `.codex` remain read-only. Missing/unsupported isolation fails as a
tool error; there is no automatic unsandboxed fallback. Native workspace mode
currently requires Linux; Codex uses its platform sandbox. Dependencies and
build caches outside the workspace are unavailable unless part of the system
runtime: arrange them inside the project or explicitly choose `-fa`.
On NixOS, RECA-BS supplies Codex with a short PATH bootstrap using the installed
compiler, linker and coding tools' immutable store paths, so hidden user-profile
symlinks do not require toolchain searches.

The native OpenRouter loop reuses RECA's credential loading, streaming provider
transport, retries, tool schemas and directory/file discovery. It adds efficient
ripgrep search (`rg` on PATH), targeted symbol/context reads, batched reads,
streaming commands, timeout/exit reporting, Git inspection, directory creation,
and contextual multi-file transactions supporting edits, creation, deletion and
renaming. Reads return SHA-256 revisions; writes reject stale revisions, ambiguous
context, symlinks, hard-linked write targets and workspace escapes. The patch
engine validates every operation before writing, preserves permissions on edits,
uses temporary files and atomic per-file renames, and rolls back failures without
Git reset/stash. Multi-file commits are not globally atomic: interrupted commits
retain private `.reca-bs-recovery-*` preimages and a manifest for manual recovery.
Concurrent changes detected during rollback are preserved. Use `preview: true`
with `apply_patch` to inspect its diff before writing.

Native tool rounds are capped at 16 by default, or 64 with `-ds`, with a maximum
of 256. Each round accepts at most 32 tools. Three rounds with only failed tools
stop the agent. Context is compacted before policy limits where possible; important
handoffs and recent exchanges are retained. Codex manages its own model loop; RECA-BS bounds
wall time and observed tool items (8 × `max_turns`) rather than pretending to
control Codex's internal model rounds. `-ds` increases bounds and adds completion
instructions; it never blindly repeats a successful final answer. Neither backend
runs indefinitely. Model-facing command results are bounded with head/tail
retention; terminal stdout/stderr streams are not cut off at that capture limit.

The mock backend is free and executes the same native tools. A script is a JSON
array of assistant turns with `content` and/or `tool_calls` (`name`, `arguments`).
In mock arguments only, `$revision:filename` substitutes a revision from an
already-read or patched file. This allows deterministic coding scenarios and
conflict tests without API access. The built-in mock just inspects the directory.

The default renderer looks like a shell: real commands and friendly tool aliases
(`inspect file`, `search code`, `search web`, `edit`) use the captured shell prompt.
The optional Fish/Bash integration above preserves the prompt's ANSI colors and
Nerd Font icons. Captured module styling is preserved: the directory can be blue
while `via` is white and the Git, package, and Rust segments keep their own colors.
RECA-BS never invokes a shell profile, custom Starship command, or Neovim plugin
to obtain styling. On a restored workspace, a captured prompt for another
directory is ignored. Without integration, an installed Starship can supply its
built-in directory, Git branch/status, package, Rust, and Nix modules using the
user's configuration. These bounded, read-only probes exclude duration and custom
modules, disable Git fsmonitor and optional index writes, and disable automatic
Rust toolchain installation. Explicit templates take precedence; without Starship,
the fallback uses the real directory and a bounded `rustc --version` discovery.

Optional presentation settings go inside `bs.json` alongside existing settings:

```json
{
  "presentation": {
    "prompt_template": "{directory} via 🦀 v{rust_version}{icons}\n❯ ",
    "prompt_icons": "󰣏󰨐󰜋󰨐󰣏",
    "shell_name": "fish",
    "syntax_theme": "gruvbox"
  }
}
```

The five icons default to `󰣏󰨐󰜋󰨐󰣏` and remain configurable. Omit `prompt_template` to prefer
the actual captured prompt. `RECA_BS_PROMPT_TEMPLATE` and `RECA_BS_PROMPT_ICONS`
override template settings. Placeholders are `{directory}`, `{rust_version}`,
`{rust}` (the entire Rust segment, only for Cargo workspaces), and `{icons}`.
`syntax_theme` accepts `gruvbox` (default) or bundled Syntect themes. Edit scenes use a transparent,
warm Gruvbox-inspired status/gutter rather than executing the user's editor.

Only the newest prompt's **icons** receive RECA's moving grey-to-blue highlight
(20 Hz, Unicode grapheme/cell aware). There is no extra animated status bar.
Animation frames update only the icon cells in a single write, without clearing
or repainting the header and arrow. A blank separator precedes the first agent
interaction. After the final response, the parent shell or REPL input editor
supplies the next prompt; RECA-BS does not print an extra noninteractive one.
Completed headers retain their static shell module colors and `❯` is green,
including after edit scenes. Header clipping preserves ANSI styles and Unicode
graphemes while reserving room for the icons. Terminal resize never rewinds
into reflowed history. Shell interactions have a blank separator; streamed chunks
do not acquire extra newlines, and intentional stdout/stderr newlines are retained.
Nix PATH exports and quoted Bash wrappers are unwrapped for display only; the
original executed command remains available with `--debug`/`--verbose`.
Applied file changes show green/red diffs with subtle
backgrounds and a brief syntax-highlighted, numbered buffer, moving visual cursor,
and `:w` transition. The snapshot is permission-checked **after** the reliable
patch engine applies changes. The scene is read-only: `:w` never writes files.
Previewed, declined, failed, removed, unreadable, or oversized files get a factual
diff instead. Incoming output settles animations immediately rather than delaying
tools, approvals, or cancellation. Resizing an editor scene settles it without
cursor-up into reflowed scrollback.

Models may occasionally put a contextual fictional question in commentary using
`<shell-dialogue>...</shell-dialogue>`. This becomes a separate render-only event,
limited to one per turn after real activity, followed by the configured shell's
unknown-command response. It is **never executed**, never a registered tool, and
never sent to interactive input. There are no extra model requests for dialogue.
Normal theatrical output has no simulation/debug labels. Commentary and terminal
final answers use render-only shell dialogue followed by the shell's unknown-command
response, never actual execution. Fictional shell responses are white; actual
tool failures remain red. Commands retain display-only Fish-style lexical colors
in scrollback (white command names, cyan arguments/options, yellow quotes;
fictional unknown command names are red). Highlighting never evaluates command
text, substitutions, or shell profiles. `--debug` identifies
fictional dialogue and keeps exact command/MCP details accessible.

Kitty displays actual Codex `imageView` files and received MCP image results
inline, with source dimensions/size and pixel-aspect-preserving scaling. Images
are validated and bounded; local image reads obey the current workspace policy,
including symlink rejection. Large previews are downscaled to 2048 pixels while
metadata retains source dimensions. Non-Kitty, redirected output, and tmux get
metadata and a truthful fallback; no fake image is generated. Screenshot/window/
region MCP actions use inspection aliases when supplied by an authorized backend.
The renderer adds **no capture or control permission**. Phase 4A's opt-in
Hyprland tools supply actual captured images to both backends; workspace-only
Codex still disables host MCP/computer access. Protocol bytes, decoded pixels,
aspect sizing and event routing are tested; a separate opt-in live Hyprland test
checks real captures, input and model vision.

`-no` disables dialogue, editor scenes and animation but retains factual activity,
diffs, actual images and errors. `-fno` suppresses everything except the final
answer and required errors/prompts. `NO_COLOR` removes SGR styling; non-truecolor
terminals get ANSI palette colors, and `TERM=dumb` gets concise text. Untrusted
cursor/clipboard/graphics escapes are stripped. Concise, final-only, and redirected
final answers remain plain text without fictional dialogue.

The runtime still communicates through bounded events and does not depend on
rendering. Native Hyprland capture/control requires full access as described
below. PTYs/background terminals and child agents are not exposed. Full access
controls permissions; it does not imply that
unsupported tools exist.

### Native computer use (NixOS + Hyprland)

Computer use is included in **`-fa` / `--full-access`**, with no separate flag.
It enables window enumeration, focused-window information, screen/window/region
screenshots, bounded `wait_for_window` queries, movement, clicks, scrolling,
typing, key taps/combinations and window focus when supported. Desktop input
still requires confirmation for every action. Default workspace mode and `-wa`
disable desktop access. This permission is invocation-only: no preset or saved
session grants it, so pass `-fa` again when resuming. `--computer-info` diagnoses
PATH/session dependencies without accessing desktop contents. Missing desktop
dependencies or model vision support leave ordinary full-access coding usable,
with an availability status instead of advertising unsupported desktop tools.

```sh
reca-bs --computer-info
nix-shell -p grim wtype wlrctl
target/debug/reca-bs -c -fa --new-session "Inspect my test application"
target/debug/reca-bs -c -fa "Interact with my harmless test application"
```

`hyprctl` and `grim` must be on PATH. Native addressed Hyprland dispatchers
handle ASCII typing, key combinations, clicks, movement and focus. Unicode uses
optional `wtype`, subject to compositor virtual-keyboard support. Scroll prefers
`wlrctl`'s unprivileged Wayland virtual pointer; without it, `ydotool` requires an
**already configured, accessible** ydotoold socket. No package is installed by
RECA-BS, no root daemon is started, and no uinput/seat/security permissions are
changed. A failed input helper is never automatically retried through another
backend, since input might have been partially delivered.

Every input/focus operation requires an explicit `y` confirmation showing the
exact target and action/text. Enter/N declines; paste never approves. Redirected
input fails closed. Focus temporarily moves to the approved target and returns
to the approving window after capture unless the user changed focus themselves.
Input requires a fresh `inspect_window` image from a previous model round,
matching address/PID/class/geometry, and coordinates inside that window. Geometry
and focus are rechecked after approval and during typing. Each mutating action
returns **real post-action pixels**, not a claimed success. A new observation is
required before another mutation in the same model batch; read-only tools can be
batched (at most two image-producing tools per model response, so new captures
are not discarded before the model sees them). Sensitive operations require exact authorization; the agent is instructed
never to enter passwords, bypass authentication or change security without it.

`grim -s 1` captures in global logical coordinates, including negative monitor
offsets, scale and rotation. Tool metadata supplies the logical origin/dimensions
and the JPEG dimensions needed to map downscaled vision pixels back to desktop
coordinates. Captures are visible regions: other windows/overlays are **not**
removed, and hidden/minimized windows are not secretly captured. `inspect_window`
can target `active`, an exact address, or an unambiguous class/title. Regions must
fit desktop bounds. Kitty gets actual inline pixels using the existing renderer,
with metadata/fallbacks elsewhere; previews are rate-limited. `-no` stays factual;
`-fno` suppresses ordinary activity but never permissions/errors.

OpenRouter receives actual JPEG `image_url` data parts after the complete tool
result batch. An explicit model advertising image input in its catalog is
required for desktop tools; unverified `openrouter/auto` cannot use them. Codex receives supported
dynamic-tool `contentItems` with `inputImage/imageUrl`, after checking `model/list`
image modalities. This uses the documented [Codex app-server dynamic-tool
protocol](https://developers.openai.com/codex/app-server/), not invented screenshot
notifications. The installed Codex protocol registers tools at thread creation,
not on resume: older non-computer threads can continue coding with `-fa`, but
need `--new-session -fa` to gain desktop tools. Computer-enabled threads remain
resumable, but their persisted tools cannot grant permission; calls are
independently denied when `-fa` is absent.

Only the latest two images remain in OpenRouter history; older entries retain
capture metadata. Base64 is excluded from text-size/token heuristics and
compaction summaries; provider-reported usage still includes actual image cost.
Recent images, history and the factual `computer_log` (last 256 entries; text input
redacted from activity logs) use existing private, bounded session storage. These
images can contain private desktop data; do not share session files.

Optional limits in `reca/bs.json` (permission cannot be enabled here):

```json
{"computer":{"max_tool_calls":256,"max_consecutive_failures":3,"max_actions":60,"max_screenshots":80,"timeout_seconds":300,"min_capture_interval_ms":400,"observation_max_age_seconds":30,"preview_interval_ms":1500}}
```

Helpers have a 5-second timeout, bounded binary output and owned process-group
cleanup on cancellation. Esc/Ctrl+C immediately cancels while the RECA terminal
receives keyboard input; SIGINT is handled during approvals too. There is no
global desktop keyboard hook: while another app owns keyboard focus, Esc/Ctrl+C
can go to that app instead. Return to the RECA terminal or send SIGINT to cancel.
Global-seat Unicode/wheel helpers check focus before/after delivery but cannot
atomically lock out a concurrent physical focus change. Avoid interacting with
the desktop during an approved action. `-fa` remains unsandboxed shell access:
the computer flag guards these tools, not hostile arbitrary host shell commands.
Non-Hyprland desktops/portals and invisible off-screen capture are unsupported.

Opt-in live testing (opens only its own harmless Kitty app, then closes it and
restores the previous focus; private before/after artifacts are retained):

```sh
cargo build --example computer_fixture
export RECA_BS_FIXTURE_BIN="$PWD/target/debug/examples/computer_fixture"
export RECA_BS_DESKTOP_TEST_ROOT=/tmp
nix-shell -p grim wtype wlrctl --run 'cargo test --lib live_hyprland_capture_input_and_visual_verification -- --ignored --nocapture'
# Add RECA_BS_LIVE_CODEX_VISION=1 for a real paid/authenticated Codex turn.
```

The paid check reads a random challenge available only in screenshot pixels,
types it into the fixture, and compares the actual resulting state. Shell/file
shortcuts invalidate that check. Offline tests verify OpenRouter image delivery,
Codex dynamic-tool images, permissions/revocation, stale observations, coordinate
mapping, affirmative/declined/cancelled PTY approvals, and helper cleanup. Live
testing also checks clicks, typing, scrolling and second-monitor offsets when
available; mixed scale/rotation are covered by deterministic geometry tests.

Verification:

```sh
cargo fmt --check
cargo check --all-targets
cargo build --bins
cargo clippy --all-targets
cargo test
```

RECA-BS tests exercise CLI normalization, fake Codex RPC sessions/results,
resume, failures, timeout/process cleanup, native mock coding transactions,
conflicts, stale edits, workspace escapes, hard limits and Linux isolation.
Phase 2 adds separate-process persistence/terminal isolation, real Bash/Fish hooks,
numbered/UUID resume, permission reapplication, corrupt-checkpoint recovery,
OpenRouter history/compaction over a local HTTP fixture, retention/locks,
structured diff events, and PTY tests for the selector, REPL, cancellation and
original RECA startup/quit. Offline fixtures do not claim to test live model quality.
Fake Codex tests do not use your authentication or spend model credits. The
ignored `live_codex_coding_and_patch` integration test uses one live session:
`cargo test --test reca_bs live_codex_coding_and_patch -- --ignored --nocapture`.
The ignored `live_native_search_and_fetch_sources_reach_context` test runs real
Bing and public-URL requests through native tools, without any paid model calls.
