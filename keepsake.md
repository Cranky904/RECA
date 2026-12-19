# RECA Keepsake

Notes on what's worth carrying from RECA 1.0 (TUI and `reca-bs`) into the personal computer
assistant rewrite. Line counts and paths are as of 2026-12-19, before anything was deleted.

> **Before deleting anything:** `src/web/`, `src/bs/`, `src/lib.rs`, `tests/`, `docs/`,
> `examples/` and `shell/` are **untracked**, and 14 tracked files have uncommitted changes
> (about 1.8k lines). If they're deleted now, git history won't have them. Commit everything
> first, then tag it (e.g. `git tag reca-1-tui-final`) so every path below stays reachable
> with `git show reca-1-tui-final:<path>`.

Legend: **Port** means lift the code mostly as-is. **Pattern** means keep the design and
rewrite the code. **Data** means user state to migrate or keep reading.

---

## 1. Port: standalone modules with no TUI coupling

These don't depend on ratatui or `App`, or only barely. They're the most valuable code in the repo.

### Web research engine: `src/web/` (~2.4k lines with tests) **Port**
- `mod.rs`: `Research::execute(name, args)` handles `web_search`, `web_search_many`
  (concurrent), `web_open`, `web_find`, `web_extract`, and the `fetch_url` alias.
  `definitions()` returns the tool schemas, and `INSTRUCTIONS` is the system prompt fragment
  that tells the model to treat pages as untrusted, never invent sources, and cite real URLs.
- `providers.rs`: the `SearchProvider` trait plus Exa, Brave, Tavily, SearXNG and the
  Bing HTML fallback, with a normalised `SearchResult`.
- `transport.rs`: **SSRF protection** (`public_ip`, `validate_url` rejects private,
  loopback and link-local addresses and checks every redirect hop), bounded downloads, and
  `Retry-After` handling.
- `extract.rs`: HTML to readable text with links (scraper). `pdf.rs` handles PDF text.
- `cache.rs`: a SQLite search/page cache with TTL and size limits.
- `config.rs`: `web.json` with `allow_paid` (an API key never authorises spending by itself),
  per-call and total token caps, `max_spend_usd`, and QPS limits.
- `docs/web-research.md` documents setup, pricing and the threat model. Keep it.
- Tests: `src/web/tests.rs` (933 lines).

### Long-term memory: `src/memory.rs`, `memory_retrieval.rs`, `memory_extraction.rs` **Port**
This is the core of a personal assistant and it's well designed.
- SQLite schema with migrations, including legacy migration (`memory.rs:175-290`).
- Types: `Preference, Fact, ProjectFact, Decision, Procedure, Event, Relationship,
  TemporaryContext`. Scopes: `Global / Project / Conversation`.
- Each row stores confidence, importance, retrieval and reinforcement counts, pinned,
  keywords, entities, `expires_at`, and provenance (`source_conversation_ids`,
  `source_message_ids`).
- **Correctness properties worth preserving:**
  - Equivalent memories get *reinforced*, not duplicated (fingerprint plus n-gram similarity).
  - Corrections *supersede* the old row (`superseded_by`) instead of overwriting it.
  - Forgetting leaves a **tombstone**, so automatic extraction can't recreate a rejected memory.
  - An extraction log keeps the extractor from reprocessing its own injected memories.
  - Conversation-scoped memories never leak between chats. `TemporaryContext` expires.
- `memory_retrieval::rank`: a hybrid score with no dependencies (lexical 0.45, char n-gram
  Jaccard 0.25, scope, quality, reinforcement, usage, pinned, recency). It **may return zero
  results** rather than inject weak matches.
- `memory_extraction.rs`: parses and validates extractor and reranker JSON, rejects invented
  source IDs, drops weak guesses, and lets the reranker pick nothing.
- The callers live in `provider.rs:707-980` (`rerank_memories`, `extract_memories_inner`,
  `enrich_memories_inner`, `memory_pack`). Extraction looks only at the latest real
  user/assistant turn (`extraction_evidence`), never at injected memories or summaries.
- Model-facing tools: `memory_search / inspect / add / update / forget` (`tools.rs`).
- The memory-map fields (`MemoryMapState`, `collision_free_map_y`) are TUI cosmetics and can go.
  Keep `generated.short_title` and `emoji` if the new UI shows memories.

### Conversation Recall: `src/recall.rs` (848 lines) **Port**
- Chat JSON files stay the source of truth. A SQLite index holds titles, 5–15 keywords,
  chunk summaries and an overview.
- Indexing modes are Lazy (the default), Background and Manual. Lazy only summarises after a
  conversation is actually recalled. Summaries are cached and refreshed once the chat grows
  (`summary_cache_action`).
- Model tools: `conversation_search`, `conversation_search_messages`,
  `conversation_overview`, `conversation_read_range`, all with bounded raw-message retrieval
  by message ID.
- Summaries feed into "ideas" and into memory retrieval context.

### Codex app-server transport: `src/codex.rs` (1.3k lines) **Port**
- JSON-RPC over stdio to `codex app-server` (`Rpc::spawn / call / next`). The CLI owns
  authentication, and RECA never touches tokens.
- Browser login and logout (`open_login_browser`, `logout_signal`), account status, model
  list with reasoning efforts and image support.
- `QuotaUsage` / `Limits` give 5h and weekly quota percentages with reset detection, and
  never invent a dollar cost.
- Dynamic tools (`dynamic_tool_result`) let RECA's own tools, including image results,
  run inside a Codex turn.
- `history_input` rebuilds a Codex turn from RECA's stored role and tool history, so one
  conversation can switch between OpenRouter and Codex.
- `RpcCallError` redacts credentials only at display time.
- Has a mock RPC test harness plus ignored live tests.

### OpenRouter transport: `src/openrouter.rs` + parts of `provider.rs` **Port**
- SSE streaming that handles **fragmented Unicode, tool-call deltas, reasoning and usage**,
  with tests against a local fake server (`openrouter.rs:265-372`).
- Rate-limit retries up to 5 times with `parse_retry_after`, and `rate_limit_source` tells
  an upstream limit apart from an OpenRouter one.
- `structured_completion` (`provider.rs:983`) returns JSON for small side models such as
  the namer, ideas, extractor and reranker.
- Model catalog metadata (vision, reasoning, tools, context length, price per million
  tokens) and the credit balance (`remaining_credits`).

### Secrets and atomic storage: `src/secrets.rs` (237 lines) **Port**
- `save_private_json` / `write_private_file`: temp file plus atomic rename, `0600` files
  and `0700` directories.
- Credentials live apart from chats and config. An env var (`OPENROUTER_API_KEY`,
  `EXA_API_KEY`, …) beats the stored key.

### Desktop notifications: `src/notification.rs` (45 lines) **Port**
- Best-effort `notify-send` / `osascript` on its own thread, so it never blocks. Ready to
  use as-is for an assistant.

### Small utilities **Port if needed**
- `animation.rs`: `Animation` with easing and lerp. Toolkit-agnostic.
- `i18n.rs`: `tr(language, english)` plus the Language enum (EN/FR/DE/RU/ZH/**HU**), and
  "Always respond in {language}" is injected into the system prompt.
- `debug_log.rs`: trivial.

---

## 2. Computer use: the most relevant part for a PC assistant

Two implementations exist. **Merge them into one.**

### `src/computer.rs` (RECA, 1.3k lines) **Port the backend**
- The `ComputerBackend` trait (list windows and monitors, focus, fullscreen, capture
  window or monitor, pointer, buttons, scroll, type, keys, close) is a clean seam for adding
  other compositors later.
- `HyprlandBackend` uses `hyprctl` and `grim`, and `parse_hyprland_windows` is tested
  against `tests/fixtures/computer-hyprctl.sh`.
- The `CommandRunner` trait lets tests fake processes.
- `ComputerSession::launch` tracks the process groups of apps it started
  (`launched_by_reca`).
- Per-chat session registry with `cancel_for_chat` / `cancel_all`, and `release_all`
  lifts any stuck keys or buttons on cancel. **Keep this.**
- `normalized_key` and `character_shortcut` handle key-name normalisation.
- Tools: `computer_list_windows, screenshot, wait, launch, focus_window, set_fullscreen,
  pointer, type, keys, close_window`. Access levels are `None / View / Interact`.

### `src/bs/computer.rs` (reca-bs, 1.3k lines) **Port the safety model**
This one has the stronger guarantees. Keep these rules:
- **Every mutating action needs explicit confirmation** showing the exact target and text.
  Paste never approves. Redirected input fails closed.
- Input requires a **fresh observation**: an `inspect_window` image from an earlier round
  with matching address, PID, class and geometry, and coordinates inside that window.
  Geometry and focus are rechecked after approval and during typing.
- Each mutation returns **real post-action pixels** instead of a claimed success.
- At most 2 image-producing tools per model response. Only the latest 2 images stay in
  history (`trim_images`), and base64 is excluded from token heuristics (`text_context`).
- `grim -s 1` captures in global logical coordinates, including negative monitor offsets,
  scale and rotation. Metadata maps downscaled vision pixels back to desktop coordinates.
- `Limits` (max actions, screenshots, consecutive failures, capture interval, observation
  max age) with validation.
- A failed input helper is never retried through another backend, because input may have
  been partly delivered.
- Focus returns to the approving window afterwards. `computer_log` is redacted and bounded.
- `dependency_info()` (the `--computer-info` flag) diagnoses PATH and session problems
  without capturing anything.
- `examples/computer_fixture.rs` plus the ignored live Hyprland test opens a harmless Kitty
  app, reads a random challenge from the pixels, types it back and verifies it. **Keep this
  as the end-to-end test for the assistant.**
- Input helpers: hyprctl dispatchers for ASCII, `wtype` for Unicode, `wlrctl` (or an
  already-configured `ydotool`) for scrolling. RECA never installs anything or starts a
  root daemon.

> For an always-on assistant, the reca-bs rule "permission is per invocation, never saved"
> needs a replacement, for example a per-session grant with expiry. Keep the
> confirm-every-mutation default.

---

## 3. Patterns: keep the design, rewrite the code

### Agent loop and tool orchestration: `provider.rs:1209` `agent_loop`
- Rule from the file header: *"provider transports must not execute RECA tools themselves"*.
  Transports stream; one shared loop runs tools.
- Every capability flows from a `ProviderEvent` enum (`provider.rs:49`): Delta, Reasoning,
  Tool, confirmations through a `oneshot` responder, Done(usage, history), Error. A good
  boundary for any UI, including a voice one.
- Tool errors go back to the model as errors, never as success (an AGENTS.md rule too).
- `should_retry_empty_final`: retry once if the model ends with nothing after using tools.
- Three rounds with only failed tools stop the agent (reca-bs). Round caps are configurable.
- Confirmation choices are `AllowOnce / AllowChat / Deny`. Privilege-escalation commands
  (`command_uses_privilege_escalation`) always need fresh approval.

### Context compaction: `provider.rs:1044-1200`, `bs/context.rs`
- Defaults: start at 65% of the model context, compact down to 40%, reserve 20% for the
  response, fall back to 32k tokens when the window is unknown, keep the last 12 messages
  verbatim (`RecallConfig`).
- Incremental compaction only summarises newly aged messages.
- The summary keeps goals, decisions, paths, tool findings, errors and unfinished work. Empty
  or non-shrinking summaries keep the original.

### Side-model roles (Settings → Models)
Separate, optional, cheap models for **namer, ideas, recall summariser, memory extractor,
memory reranker, multimedia/vision fallback, image generation**. The primary model is never
used for these implicitly, and nothing that costs money is enabled by default. Keep the idea.

### Presets: `app.rs:454`
`Preset { name, icon, model, system_prompt, max_tool_rounds, memory_access,
filesystem_access, computer_access }`. Access levels:
- Memory: None / Low / Medium / High (High turns on automatic extraction).
- Filesystem: None / Low (read, list, search, `view_image`) / Medium (writes with
  confirmation) / High (writes without prompts, still confined to the workspace).
- Computer: None / View / Interact.

### Filesystem safety (`tools.rs` `safe_path`, `bs/workspace.rs`)
- Canonicalise paths and reject traversal and symlink escapes. File deletion isn't exposed.
- Write previews come with a diff (`preview_filesystem_write`, `diff_preview`).
- `browse_directories` lets a chat see directory names only, never file names or contents.

### Patch engine: `src/bs/patch.rs` (404 lines) **Port if the assistant edits files**
- Contextual multi-file operations (edit, create, delete, rename), with no line-number writes.
- Reads return SHA-256 revisions and writes reject stale revisions.
- Rejects symlinks, hard-linked targets and workspace escapes. Validates everything before
  writing. Atomic per-file renames, permissions preserved, rollback on failure, recovery
  manifest for interrupted commits. `preview: true` returns the diff only.

### Process management: `src/bs/process.rs` **Port**
- `ManagedChild` owns the **whole process group** (`process_group(0)`, then
  `kill(-pgid, SIGKILL)` on stop or drop). Needed for any assistant that launches commands.
- `run()` adds a timeout, streams output and keeps head and tail of output for the model.
- `shell()` builds the **Bubblewrap sandbox**: `--unshare-all --clearenv --die-with-parent`,
  read-only `/usr /bin /lib /nix/store /run/current-system/sw`, a private `/tmp`, only the
  workspace bound read-write, `.git` and `.codex` read-only, and **no unsandboxed fallback**.
  Handles NixOS.

### Session checkpoints: `src/bs/session.rs`
- Private atomic checkpoints, exclusive file locks, retention (200 sessions / 64 MiB).
  Corrupt records are skipped. Permissions are never persisted. Interrupted tool results
  become explicit errors instead of invented success.
- Terminal and shell identity binding is reca-bs-specific. Drop it.

### Media tools: `tools.rs`
- **`generate_music`**: model writes structured JSON (notes, chords, tempo, GM instruments,
  drums), then a hand-written Standard MIDI encoder (`build_midi`,
  `write_variable_length`, tested), FluidSynth renders it, and FFmpeg converts the format.
  `find_soundfont` honours `RECA_SOUNDFONT`. Playback is via `ffplay -nodisp`
  (`app.rs:2535`).
- **`generate_image`**: chooses size and aspect ratio from the provider's capability values,
  handles reference images, and validates transparency (rejects opaque output when alpha was
  requested).
- **`view_image`**: validated image input to the model, with path, dimensions and size.
- `get_time` (time zone aware via chrono-tz) and the `task_create/list/update/remove`
  checklist are both handy for an assistant.

### Small UX ideas worth keeping
- **Ideas**: 2–3 title-and-prompt starters for an empty chat, generated from recent titles
  and keywords by the idea model (`provider.rs:169-380`, with junk and duplicate filtering).
- **Auto naming** waits for meaningful content and can refresh later
  (`set_conversation_title`).
- Clipboard image paste is cached as a referenced PNG, and inline base64 is stripped from
  persisted history.
- Cost display in a chosen currency (`theme.rs` `CostCurrency::convert`), plus Codex quota
  shown as percentages with `~` marking approximations.
- Honesty rules throughout the prompts: never claim a tool succeeded unless it returned
  success.

---

## 4. Data and config to migrate (or keep reading)

| Path | Contents |
| --- | --- |
| `~/.local/share/reca/` | Conversation JSON files (one per chat), index, attachments |
| `~/.local/share/reca/` (SQLite) | Memory DB, Recall index |
| `$XDG_DATA_HOME/reca/bs/` | reca-bs sessions. Probably safe to drop |
| `~/.config/reca/credentials.json` | OpenRouter key (0600) |
| `~/.config/reca/search-credentials.json` | Exa, Brave, Tavily keys |
| `~/.config/reca/web.json` | Search config |
| `~/.config/reca/presets/` | Presets |
| `~/.config/reca/` settings and theme | Settings, keybinds, theme |
| `~/.config/reca/bs.json` | reca-bs config, including computer `Limits` |

The `Chat` / `Message` serde structs in `app.rs` (`Message`, `Attachment`, `Usage`,
`IdeaSuggestion` with a legacy string fallback) are the format of the existing data. Keep a
reader for them even if the new model changes.

Env vars: `OPENROUTER_API_KEY`, `EXA_API_KEY`, `BRAVE_SEARCH_API_KEY`, `TAVILY_API_KEY`,
`RECA_SOUNDFONT`, `RECA_NERD_FONT`.

---

## 5. Tests and fixtures worth keeping
- `src/web/tests.rs`, plus the memory, recall, codex and openrouter unit tests (they live
  inside each module's `#[cfg(test)]`).
- `tests/fixtures/computer-hyprctl.sh`, `codex-handshake.sh`, `codex-computer.sh`,
  `codex-coding-events.jsonl`.
- `src/bs/computer_tests.rs` (457 lines): permissions, stale observations, coordinate
  mapping, approvals.
- `examples/computer_fixture.rs` plus the live Hyprland test.

---

## 6. Safe to delete
- `ui.rs` (9.2k), `event.rs` (4.5k), most of `app.rs` (4.8k): the ratatui TUI, overlays,
  settings pages, memory map, keybind editor.
- `keybind.rs`, `theme.rs`, `icons.rs`, `markdown.rs`, `image_render.rs` (Kitty graphics),
  `lib.rs` terminal setup.
- All of reca-bs presentation: `render.rs`, `presentation.rs`, `shell_style.rs`,
  `inline_image.rs`, `interactive.rs`, `cli.rs`, the "shell dialogue" theatre, the
  `shell/` hooks, and `stats.rs` context milestones.
- `bs/capabilities.rs`: unused extension traits (`BackgroundTerminals`, `ChildBudget`).
- Note: the CHANGELOG mentions **Study Mode** and Kréta fields, but no Study code exists in
  `src/` right now (only keybind and event leftovers). There's nothing to keep there unless
  it lives on another branch.

---

## 7. Notes for the new assistant (voice / Whisper)
- `ProviderEvent` is already UI-agnostic. A voice front end (Whisper STT, then the agent
  loop, then TTS) can consume `Delta`, `Done` and the confirmation events directly.
  Confirmations will need a voice or overlay answer path that still fails closed.
- Speech-to-text can reuse the OpenRouter or Codex transports if the model accepts audio
  input. Otherwise run whisper.cpp or faster-whisper locally as a `ManagedChild`.
- Keep the AGENTS.md principles: respect access levels, return tool errors to the model,
  retrieve memory instead of dumping it, and keep memory scopes isolated.
- Current dependencies worth keeping: tokio, reqwest (rustls), rusqlite (bundled), serde,
  chrono and chrono-tz, uuid, sha2, scraper, image, arboard, globset, walkdir, libc.
  Ones to drop: ratatui, crossterm, tui-markdown, syntect, textwrap, vt100 and probably
  unicode-width.
