# RECA Changelog

All notable user-facing changes to RECA are recorded here. Releases are listed newest first and grouped by what was added, changed, or fixed.

## Unreleased

### Added

- Added Study Mode with a dedicated subject dashboard in Conversations, per-subject chats, a mouse-and-keyboard Notes manager, Markdown and vision-processed image imports, isolated Study Memory, quiz proficiency tracking, and study action shortcuts.
- Added future-facing subject source/external-ID fields for a later Kréta integration without implementing authentication.

## 1.0 — 2026-09-12

This is the first release covered by the maintained changelog.

### Added

- Added model-driven music composition through validated MIDI notes, chords, tempos, instruments, drums, velocities, and beat timing.
- Music is rendered with FluidSynth and a General MIDI SoundFont; FFmpeg is used only for final audio-format conversion.
- Generated audio is persisted as an inline attachment with filename, format, size, duration, play/pause controls, and playback progress.
- Chat generation writes to RECA's managed attachment storage; Work conversations may target workspace paths through their existing filesystem permissions and confirmations.
- Added in-app audio playback through headless FFplay, including support for multiple audio attachments.
- Added a built-in, scrollable Changelog screen under Settings.
- Added the remaining OpenRouter credit balance to the Provider setting.
- Credit balances follow the cost currency selected under Settings → Appearance.
- Added loading and unavailable states for OpenRouter credit lookups.

### Changed

- Music-generation tool activity is hidden in ordinary Chat conversations and remains visible in Work conversations.
- Restyled audio playback progress with an accent-and-gray Powerline bar.
- Redesigned new-chat ideas as short titles backed by distinct, complete prompts.
- Selecting an idea title now pastes its full prompt into the composer.
- Idea generation now requests two or three structured title-and-prompt pairs.
- Removed the clipped shortcut helper rows from tabs, pickers, and editors.
- Reclaimed the space previously reserved for helper rows in scrollable lists.
- The Provider row now shows the masked key and remaining balance instead of its storage source.

### Compatibility

- Existing chats with legacy string-only ideas continue to load safely.
- Existing settings, conversations, presets, and credentials require no migration.
