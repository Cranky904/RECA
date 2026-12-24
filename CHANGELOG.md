# RECA Changelog

All notable user-facing changes to RECA are recorded here. Releases are listed newest first and grouped by what was added, changed, or fixed.

## 2.9.88 — 2026-12-24

### Added

- Commands that mean exactly one thing take effect about 0.2 seconds after you let go, without asking Claude: "pause", "resume", "next song", "previous song", "mute", "unmute", "mute my mic", "volume up", "volume down" and "volume 40 percent". Claude hears about them with your next request. RECA leaves them to Claude when no player is running, while it works on something, or after it asked you a question.
- The popup shows for a moment what RECA heard, next to the spark, so you notice a misunderstanding right away. `popup.show_heard = false` turns that off.

## 2.9.87 — 2026-12-24

### Changed

- Simple actions ("set the volume to 40", "close that panel", "remind me at six") are done about a second sooner. Claude gives its final message along with the last tool, and RECA shows it once the tool has worked, instead of asking Claude once more only for the message. If the tool fails, Claude goes on as before.
- After you cancel, RECA is ready for the next request right away while Claude was only thinking or writing. It used to start Claude Code again every time, which takes a second or two; it still does when a tool or something in the background is running, so nothing stays behind.

## 2.9.86 — 2026-12-24

### Changed

- Replies appear while Claude is still writing them, and the bubble grows with the words. That's a few tenths of a second sooner for a short answer and seconds for a long one. Links, formatting and source lists only show once they're complete.
- The log says when the first words of a reply could be read.

## 2.9.85 — 2026-12-24

### Changed

- RECA answers another 0.2 to 0.3 seconds sooner. It transcribes what you've said whenever you pause, while you still hold the key. If you say nothing more, the text is ready when you let go. This works for up to 29 seconds of speech; in a loud room, where pauses can't be told apart, RECA transcribes after you let go, as before.
- The first request after RECA starts is no slower than the others. Whisper prepares for it ahead of time, which takes the graphics driver a second or two.

## 2.9.84 — 2026-12-24

### Added

- The log says how long each spoken request took from releasing the key to the reply, and what the time went into: the end of the recording, Whisper and Claude.

### Changed

- RECA answers up to 0.2 seconds sooner. It stops recording as soon as it hears that you're done, instead of always 0.15 seconds after you release the key (`audio.tail_ms` is now the longest it waits, as in a noisy room). It also keeps the GPU awake while you speak, because Whisper is slower on one that has been idle.

## 2.9.83 — 2026-12-23

### Fixed

- After a very large screenshot (over 2000 pixels), clicks landed far from where they should. Claude Code shrinks such pictures before Claude sees them, so the coordinates no longer fit. RECA doesn't make them any larger than that now, and looks at a smaller area to read small text.

## 2.9.82 — 2026-12-23

### Fixed

- "Tell me when this is finished" also works for programs that close their window when they're done. The trigger watching it waited forever.

## 2.9.81 — 2026-12-23

### Fixed

- "When Firefox closes" means the browser. Browsers and many other programs run a process of the same name for every tab or task, and a trigger fired for each of those.

## 2.9.80 — 2026-12-23

### Fixed

- Music RECA has played no longer takes up memory (10 MB for every minute of it) until the next piece or a restart.

## 2.9.79 — 2026-12-23

### Fixed

- A panel whose page crashes, as happens first when memory runs out, loads again. It stayed open as an empty window, and RECA waited for an answer nobody could give.

## 2.9.78 — 2026-12-23

### Fixed

- A button in a panel that runs something risky (deleting files, sudo, shutting down) asks for your OK with the exact command, as RECA's own shell commands do. It ran without asking.
- RECA can't change the panel that asks for your approval.

## 2.9.77 — 2026-12-23

### Changed

- Requests from `reca ask` and panel buttons, and events RECA reacts to, carry the time, as spoken ones do. "In ten minutes" needs no extra step or guess there either.

## 2.9.76 — 2026-12-23

### Added

- When Claude can't be reached, a notification tells you after a few seconds, and why (no internet, overloaded). The spark used to turn for three minutes before you heard anything. RECA still keeps trying, and a double tap stops it.

## 2.9.75 — 2026-12-23

### Fixed

- A link to a file (or a mail address) in a panel opens in the program for it. It took the panel's place, buttons and all.

## 2.9.74 — 2026-12-23

### Fixed

- "Tell me when my download is done" tells you when it's done. A trigger for new files in a folder fired when a download or a copy began, with the browser's `.part` file or an empty one. It now waits until the file is complete.

## 2.9.73 — 2026-12-23

### Fixed

- Reminders come on time when Claude is in the middle of something else or can't be reached. If it hasn't started on one within a minute, RECA shows a notification itself. Without internet it took more than three minutes, as Claude Code keeps trying that long.

### Changed

- Unlocking the screen (`loginctl unlock-session`) needs your OK, which can't be given while it's locked. Anyone in the room could have asked RECA to do it.

## 2.9.72 — 2026-12-23

### Fixed

- Checklists, notes and other panels that save something still have it when they're opened again. All of it was gone as soon as the last panel closed.

### Changed

- A panel that opens within a minute of the last one closing appears in about 0.1 seconds instead of 0.8: Chromium stays that long before it ends.

## 2.9.71 — 2026-12-23

### Fixed

- When something RECA left running in the background is done (a long build, a subagent) and it goes on from there, you see the spark, and a double tap or `reca cancel` stops it. It worked invisibly, and nothing could stop it.
- What comes of such a job goes to whoever asked for it: started from Discord, the answer now arrives there instead of on the computer.
- Changing the model or other settings no longer ends jobs in the background right away. As with a new conversation, they have until your next request.

## 2.9.70 — 2026-12-23

### Fixed

- RECA no longer clicks somewhere arbitrary when it mixes up two screenshots. A point outside the latest one is refused with an explanation, and it looks again. (This had happened once in 40 clicks.)
- Pressing "G" types a capital G, which means something else than "g" in Vim and many other programs.

## 2.9.69 — 2026-12-23

### Fixed

- Triggers for programs starting or exiting notice more of them: scripts ("tell me when train.py is done" only saw `python3`), Firefox (which calls itself `GeckoMain`), and programs that another one turns into, as wrapper scripts and `cargo run` do.
- A trigger for a time of day ("every morning at 8") always fires. When others had used up the hourly limit, it was skipped without a word.

## 2.9.68 — 2026-12-23

### Fixed

- When you answer in a panel's form, RECA learns which button you clicked and every box you ticked. A form with "Save" and "Delete" looked the same either way, and of several ticked boxes only the last one arrived.

## 2.9.67 — 2026-12-23

### Fixed

- When you speak for longer than 30 seconds, everything you say arrives. Whisper hears half a minute at a time and was cut off mid-sentence there, after which it left out up to a third of the words, or made some up. RECA now makes the cut in a pause. Long Discord voice messages get the same treatment.

## 2.9.66 — 2026-12-23

### Changed

- RECA knows what time it is when you speak or write to it on Discord. "Remind me in ten minutes" used to need an extra step to look at the clock, or a guess.

## 2.9.65 — 2026-12-23

### Changed

- More permanent deletions need your OK: `rsync --delete`, Python, Node.js, Perl or Ruby one-liners that delete files, Btrfs subvolumes and ZFS pools, GitHub repositories, and wiping old Nix generations (`nix-collect-garbage -d`). Of 155 commands RECA has run so far, none would have asked because of this.

## 2.9.64 — 2026-12-23

### Changed

- RECA can choose how large the screenshot after a click or key press is, which saves usage. It already tried to, without effect.

### Fixed

- A trigger with a condition its kind doesn't have (a window trigger with a `name`, or `days` with "every 30 minutes") is refused with an explanation. The condition was dropped without a word, so the trigger fired for every window, or on every day.

## 2.9.63 — 2026-12-23

### Fixed

- When Discord can't be reached for a moment, RECA tries again: up to a few minutes for its answers and forwarded messages, a few seconds for what it sends on request. One dropped connection was enough to lose an answer without a word.

## 2.9.62 — 2026-12-23

### Fixed

- When a corner has no room left for another panel, it opens beside the others. It used to cover the last one exactly, and so did every further one.

## 2.9.61 — 2026-12-23

### Fixed

- When Claude Code dies (memory ran out, say), only the task it was working on fails. Requests it hadn't started go to a new one, an answer that was already finished is shown, and a request sent just as it died no longer fails with "Broken pipe".
- An error that comes up while you're speaking, or right before another reply, is shown after that reply instead of never.
- A reply you haven't seen comes up as well when what you asked after it needed no answer.

## 2.9.60 — 2026-12-23

### Fixed

- When you ask something else while RECA is finishing its answer, or a reminder comes in between, the bubble shows both answers. Only the last one was shown.
- The reply chime doesn't play into the microphone while you're speaking.

## 2.9.59 — 2026-12-23

### Fixed

- "What did I copy?" gives RECA the text when a program offers both a picture and text, as spreadsheets do. It got the picture, which costs more and is harder to read. Copied pictures stay pictures.
- Text copied from a web page is read as plain text also when the page's code is offered first.

## 2.9.58 — 2026-12-23

### Fixed

- A panel whose HTML is too large for Chromium is refused with the reason and what to do instead. It used to come up empty while RECA thought it was fine, and pages of about 700 KB could be affected already, because symbols and spaces count three times.

## 2.9.57 — 2026-12-23

### Fixed

- A trigger for a folder being created or deleted fires for an empty folder, too. Only files in it counted.
- When a watched folder can't be read for a moment (a network drive, for example), its files aren't reported as deleted and then as new.

## 2.9.56 — 2026-12-23

### Fixed

- A reply like "Reference: XK42PQ" or a list with "Source: HDMI 1" in it is shown. RECA took such lines for the sources of a web search and dropped them with everything after them, sometimes the whole reply. Now they have to have a link.
- A reply that is only an address is shown instead of nothing, and addresses on this computer or your network (`http://localhost:3000`) stay in replies.

## 2.9.55 — 2026-12-23

### Fixed

- "Pause" pauses everything that can be paused. When something that can't be (a live stream) came first, the rest kept playing and RECA only heard that it failed.

## 2.9.54 — 2026-12-23

### Fixed

- With a mistake in `config.toml`, RECA starts with the settings that last worked and tells you what's wrong. While it was running it already ignored such a file, but after the next login it didn't start at all.

## 2.9.53 — 2026-12-23

### Fixed

- A reply that arrives while you're speaking to RECA is no longer thrown away unseen. It comes back after you click the answer to what you just asked.
- Double-clicking the reply bubble doesn't take the next unread reply with it, and a click that lands just as a new reply appears doesn't dismiss it.

## 2.9.52 — 2026-12-23

### Fixed

- When Claude Code hangs, a long request gives up after 15 seconds and says so. RECA could neither send it nor cancel it until a restart.
- When the panel helper hangs, it's stopped and starts afresh with the next panel. All panels, approval questions and the desktop overview waited for it forever.
- Music with absurd octaves or lengths is refused instead of coming out as noise.

## 2.9.51 — 2026-12-23

### Fixed

- A risky command is refused when RECA hangs while it should ask you. Claude Code waits two and a half minutes for the question to be answered and then runs the command anyway, so RECA now always says no before that. The check that keeps friends' browsing off your home network had the same gap.
- Commands nested so deeply that RECA stops looking need your OK. They used to pass.

## 2.9.50 — 2026-12-23

### Changed

- RECA looks into a shell script before running it, if the script is less than a day old or kept in RECA's own folder: risky commands in it need your OK like any others, and the approval panel shows the script. Writing them to a file first used to get around the question. Your older scripts and those of installed programs run as before.

## 2.9.49 — 2026-12-23

### Fixed

- A reminder that comes due while your usage limit is reached or the internet is gone still shows up, with its instructions as you set them. You only saw the error for a few seconds, and the reminder was gone.

## 2.9.48 — 2026-12-23

### Fixed

- When a trigger answers while an earlier reply is still on screen (two reminders while you're away, for example), the earlier one comes back after you click the newer one. It was lost. Up to ten are kept, the same text only once, and asking RECA something new clears them.

## 2.9.47 — 2026-12-23

### Fixed

- Risky commands are found when Hyprland, a terminal or tmux is asked to run them (`hyprctl dispatch 'hl.dsp.exec_cmd("rm …")'`, `kitty sh -c '…'`, `tmux new -d '…'`). They ran without asking. So did logging out through `hyprctl --batch` or `hyprctl eval`, and killing a window's program.

### Changed

- RECA knows how to open a program on another workspace with Hyprland's Lua commands; it used to try the old way first, which fails.

## 2.9.46 — 2026-12-23

### Fixed

- Saving `config.toml` in an editor no longer makes RECA switch to the default settings for a moment. Editors empty the file before they write it, and when RECA looked just then, it changed the hotkey and the popup, restarted Claude Code and loaded another speech model, then did it all again to go back. Changes now apply within a second.

## 2.9.45 — 2026-12-23

### Fixed

- When PipeWire hangs, RECA says that the microphone doesn't respond after four seconds and goes on. It used to freeze on the listening bubble: no hotkey, no replies and no `reca quit` until it was killed.

## 2.9.44 — 2026-12-23

### Fixed

- Programs RECA opened for you stay open when its service stops or restarts. systemd closed them all along with it, and it stopped RECA altogether when one of them ran out of memory. Run `reca install-service` again once to get this.
- `reca quit` ends Claude Code properly, so commands it was running in the background don't stay behind.
- Small helper programs no longer stay behind when RECA crashes.

## 2.9.43 — 2026-12-23

### Fixed

- Risky commands are found when they're printed into a shell (`echo 'rm …' | bash`, `source <(echo …)`, `eval "$(echo …)"`), and after a `case … in` or a comment with a quote inside `"$(…)"`. They ran without asking.

## 2.9.42 — 2026-12-23

### Fixed

- After a usage window has reset, RECA says so instead of naming how much was used before as if it still counted.
- The battery of a wireless mouse or headset isn't taken for the computer's.

## 2.9.41 — 2026-12-23

### Fixed

- `reca ask` passes on text with several lines as it is. Line breaks and indentation were lost, which garbled code and lists.

## 2.9.40 — 2026-12-23

### Fixed

- A panel whose window doesn't appear in time is closed again, and the panel helper starts afresh for the next one. It stayed in the list of open panels, trying again waited for the same window, and it could still pop up later in no particular place.

## 2.9.39 — 2026-12-23

### Fixed

- When `config.toml` is a link (to a dotfiles repository, for example), changing a setting by voice changes the file it leads to. RECA replaced the link with a file of its own. The file's permissions stay as they are, too.

## 2.9.38 — 2026-12-23

### Fixed

- Code that's too long for one Discord message keeps its indentation where it's split. The first line of each further part lost it.

## 2.9.37 — 2026-12-23

### Changed

- Triggers for failed commands ignore those you stop with Ctrl+C.
- RECA can replace a trigger by its name, too. It used to end up with two.

### Fixed

- File and process triggers notice what happens right after they're set. RECA first looked up to two seconds later and took what it found then as the starting point, so a quick build or download went unnoticed.
- A trigger for a program starting doesn't fire for commands RECA runs itself.
- In folders with more than 5,000 files, triggers no longer report files that weren't created or deleted. Folders where only new or removed files matter are cheaper to watch.
- The bash hook reports a command that's run twice in a row both times, doesn't report the last command of an earlier shell when a terminal opens, and tells how long commands took. If you use it in bash, open a new terminal to get it.

## 2.9.36 — 2026-12-23

### Fixed

- After `reca download-models`, RECA hears you right away. It kept saying "Speech model missing" until it was restarted.
- When the speech model can't be loaded (the graphics driver isn't ready at login, for example), RECA tries again with your next request instead of failing until a restart.
- A recording with a muted microphone no longer slows the next request down: Whisper's buffers were thrown away each time.

## 2.9.35 — 2026-12-23

### Fixed

- Risky shell commands are also found in `xargs -i`, `stdbuf -o L`, `taskset`, `chrt`, `exec -a`, `command -p`, `trap '…' EXIT`, `fd -x` and fish's `and`/`or`/`not`. They ran without asking.
- Deleting everything in `/tmp` (`rm -rf /tmp/*`) asks first. Single scratch files and folders still don't.
- The approval panel closes when Claude Code crashes or has to be killed. It used to stay for up to two minutes with nothing behind it.

## 2.9.34 — 2026-12-23

### Fixed

- Files sent to RECA on Discord are deleted after a week also when RECA keeps running. They were only cleaned up when it connected.

## 2.9.33 — 2026-12-23

### Fixed

- Notification triggers see the whole text of a notification. It used to end at the first line that closes with a quotation mark.

## 2.9.32 — 2026-12-23

### Fixed

- Risky shell commands are found after text in `$'…'` quotes with an escaped apostrophe (`echo $'it\'s done'; rm -rf …`). Everything after it used to go unchecked, so it ran without asking.
- They're also found inside `function f { … }`, and when run through `time -p`, `flock`, `parallel`, `coproc`, `env -S`, `busybox`, `strace`, `unshare` or `systemd-run`.

## 2.9.31 — 2026-12-23

### Fixed

- Music with a drum track that also names its instrument ("drums", "standard kit") plays instead of failing.
- A click isn't refused because of a leftover drag target.

## 2.9.30 — 2026-12-23

### Fixed

- RECA's desktop notifications arrive. Nearly all of them failed ("unrecognized option '-1'") unless RECA happened to choose how long to show them, and so did any whose title or text starts with a dash. Reminders that were meant to notify you were affected too.

## 2.9.29 — 2026-12-23

### Fixed

- Window triggers and RECA's own window rules no longer drop out for five seconds after a very long window title with accented or non-Latin letters. Hyprland cuts such titles in the middle of a letter, and RECA then lost its connection.
- One window with a broken title no longer keeps RECA from listing or finding any window.

## 2.9.28 — 2026-12-23

### Fixed

- Cancelling while RECA is still rendering music stops it. The music used to start playing a moment later anyway.

## 2.9.27 — 2026-12-23

### Fixed

- Text RECA copies can always be pasted as text. Words that happen to start like a PDF or GIF file couldn't be, and a whole HTML page's code was offered as formatted text.

## 2.9.26 — 2026-12-23

### Fixed

- "Pause" and "what's playing" work with players that play something without a title. They were left out, and when no player had a title, every media request failed with "No player could handle this command".

## 2.9.25 — 2026-12-23

### Fixed

- When RECA presses a key or clicks and the check afterwards can't take a picture (the window just closed, for example), it's told that the action worked. It used to look like a failure, so RECA could do it a second time.
- The picture after an action shows the same monitor as the one before it, not whichever is focused.

## 2.9.24 — 2026-12-23

### Fixed

- A daily or repeating trigger that came due while the computer was asleep is skipped when it's more than ten minutes late, as it already was when RECA wasn't running. A 9:00 routine used to run at whatever time you woke the computer. One-time reminders still arrive late rather than never.

## 2.9.23 — 2026-12-23

### Changed

- When many things a trigger waits for happen at the same moment, it fires once and names them together. Starting a program with a dozen processes, or unpacking an archive into a watched folder, used to wake Claude separately for each one until the hourly cap.

## 2.9.22 — 2026-12-23

### Changed

- Cancelling a task takes the spark off the screen right away. It used to stay until Claude Code had shut down, half a second to two seconds later.

## 2.9.21 — 2026-12-23

### Fixed

- Using the hotkey in a shortcut (right Ctrl + C, for example) no longer throws away a reply you haven't clicked yet. It comes back once the shortcut is recognised.

## 2.9.20 — 2026-12-23

### Fixed

- Looking at a window on a workspace that isn't on screen no longer shows RECA whatever else is at that spot. It's told that the window is out of view, so it can switch to it first.
- Screen triggers that watch a window wait while it's out of view, instead of taking the windows of another workspace for a change.

## 2.9.19 — 2026-12-23

### Fixed

- A trigger for a window being focused fires when you switch to that window, not again every time its title changes (each browser tab, or a terminal that shows its progress). Hyprland announces both the same way. Switching to a tab whose title a trigger waits for still counts.

## 2.9.18 — 2026-12-23

### Fixed

- Double-tapping (or `reca cancel`) right after speaking cancels that request too. While your words were still being transcribed there was nothing to cancel yet, so RECA went ahead with them anyway.

## 2.9.17 — 2026-12-23

### Changed

- Changes under `[intuition]` in the settings (the hourly cap, or turning it off and on) apply right away instead of after a restart. Changes under `[computer]` still need one, and RECA now says so.
- Stopping a command's own background job (`kill $!`, `kill %1`) no longer asks for approval.

## 2.9.16 — 2026-12-23

### Changed

- Screenshots are quicker (a window in about 40 ms instead of 65), and so are the desktop overview and finding the focused window, because RECA asks Hyprland directly and gathers things at the same time.

## 2.9.15 — 2026-12-23

### Fixed

- Centering a window uses the monitor it is on, not the focused one, and its real size when it was tiled before.
- New music no longer garbles what is still playing while it's rendered.
- Speech model paths may start with `~/`.
- RECA keeps answering `reca …` commands and its own tools after a passing error such as too many open files.

## 2.9.14 — 2026-12-23

### Fixed

- Links in replies are reduced to their words cleanly: checkboxes, addresses with brackets, pictures and inline code around them stay intact.

## 2.9.13 — 2026-12-23

### Fixed

- Notices like "Fast mode is off" are really shown. Their few seconds used to run out while RECA was still working, and they could replace a reply you had not read yet. Now they wait until they can be seen, and the reply comes back after them.

## 2.9.12 — 2026-12-23

### Fixed

- Triggers no longer react to RECA itself. A notification trigger that shows a notification, or a window trigger that opens a panel, could set itself off over and over until the hourly cap.
- Screen triggers don't mistake moving to another monitor, or being set to watch another area, for a change on the screen.
- When desktop notifications can't be watched, RECA tries again less and less often instead of every second.

## 2.9.11 — 2026-12-23

### Fixed

- A damaged data file (after a power cut or a full disk) no longer keeps RECA from starting, or triggers from working. It's put aside as `….broken`, and RECA's files are now safely on disk before they replace the old ones.
- Long messages forwarded from other people on Discord are quoted in full in every part. The later parts of a split message used to lose the quote marks, so a stranger's words could look like RECA's own.

## 2.9.10 — 2026-12-23

### Changed

- RECA idles more quietly: it no longer opens every mouse, button and other input device every two seconds to see whether it's a keyboard, only new or changed ones.

### Fixed

- Unplugging the keyboard while holding the hotkey ends the recording, instead of recording until the time limit.

## 2.9.9 — 2026-12-23

### Fixed

- The popup keeps its frosted blur, and panels keep floating, after Hyprland reloads its configuration (a Home Manager rebuild does that). Hyprland drops RECA's rules then, and they used to stay gone until RECA restarted.

## 2.9.8 — 2026-12-23

### Fixed

- New panels no longer cover open ones after another panel was closed or moved. They take the first free spot in their corner, and panels on other workspaces don't count.
- When a task is cancelled while it waits for your answer in a panel, answering still works: RECA gets it as a new message. It used to be lost.
- While a question panel waits, RECA's other tools keep working, and nothing is left running if Claude Code stops in the meantime.
- Resizing an open panel keeps it where you moved it.

## 2.9.7 — 2026-12-23

### Fixed

- When Claude Code no longer has the last conversation (it cleans up old ones), RECA starts a new one with what you just asked. Before, every request failed with "error during execution".
- Failed requests show Claude Code's reason instead of a generic "error during execution" when it gives one.
- Running RECA's tests no longer resets the conversation of the RECA you're using.

## 2.9.6 — 2026-12-23

### Fixed

- Cancelling a task stops RECA's typing, key repeats and drags at once, and lets go of every key and button. It used to finish them first, and RECA didn't react to anything until then. This also works for tasks cancelled from Discord.
- Typing a long text no longer freezes RECA after 20 seconds.
- Text with very many different characters (Chinese or Japanese, for example) is typed correctly. Beyond about 240 of them the wrong characters came out, and later key presses could fail.

## 2.9.5 — 2026-12-23

### Fixed

- Risky shell commands are found after a heredoc too. An apostrophe or bracket in the heredoc's text (as in a commit message or a note) used to hide everything after it, so a delete or force-push there ran without asking.
- Text for a shell (`bash <<EOF`, `bash <<< "…"`) is checked, and mentioning a risky command in a note no longer asks for approval.

## 2.9.4 — 2026-12-23

### Fixed

- After a rebuild, a RECA that was still running could no longer find its own program, so risky shell commands ran without asking, and new conversations had none of RECA's tools. It now finds the new build.
- If the check before risky commands can't run at all, the command is refused instead of let through. The same goes for the check that keeps friends' browsing off your home network.

## 2.9.3 — 2026-12-23

### Changed

- The reply bubble stretches a little when that saves a line, so a short reply no longer leaves a word or two on a line of their own.
- Panels are as tall as what's in them, and follow it when it changes, instead of leaving empty space below. Pages that bring their own style keep their exact size.
- A panel that holds a single card or picture is filled by it, without a second frame and margins around it.
- Triggers have no cooldown any more: they fire every time, unless you ask for a pause between firings. The hourly cap still applies.

### Fixed

- Silence is really trimmed from recordings now. The voice activity model (`speech.vad`) was set up but never used, so Whisper could make up words during pauses or when nothing was said.
- RECA could crash while closing, because it freed Whisper's GPU memory as the graphics driver was shutting down. It now frees it first.
- Kaomoji in replies are never split across two lines.
- A one-time reminder is no longer skipped when other triggers have used up the hourly cap.

## 2.9.2 — 2026-12-23

### Changed

- Speech is transcribed faster when `speech.languages` has a single language, as it does by default. RECA used to detect the language anyway, which took about as long as the transcription itself.
- Whisper keeps its working memory between requests instead of allocating it for each one. This uses some more GPU memory while RECA is idle.
- The new conversation after an hour of quiet starts in the background when the hour is up, so your next request no longer waits for Claude Code to restart. If something RECA started is still running in the background, it waits for your next request as before.

### Fixed

- The chime no longer plays when RECA finishes a request without saying anything. It only announces a reply you can read.

## 2.9.1 — 2026-12-22

### Fixed

- Talking to RECA while it was working could leave it on the working spark for good, with no more replies shown until the task was cancelled. Claude Code answers messages that arrive during a task together, and RECA kept waiting for one answer to each.

## 2.9.0 — 2026-12-22

### Added

- What other people write to the Discord bot is forwarded to your DMs, with attachments. They get no reply, and Claude never sees it.
- RECA can message anyone who has written to the bot, by display name, @username or user ID. When a name fits several people it asks which one, so nobody can get your messages by copying a friend's name.
- `"block"` under `[discord.users]` drops someone's messages unread. `"ignore"`, like not being listed, now means forwarded but not answered.

## 2.8.2 — 2026-12-22

### Changed

- People listed as `"ignore"` under `[discord.users]` can be sent messages, files and pictures when you ask, while anything they write is still dropped unread.
- The README and the default settings warn that giving other people access to RECA breaks Anthropic's terms, since it runs on your Claude account.

## 2.8.1 — 2026-12-22

### Fixed

- Friends' Discord chats have RECA's kaomoji too. They came from RECA's personal memory, which friends' chats can't see, so friends got plain emoji.
- RECA picks kaomoji that Markdown doesn't mangle, in the popup and on Discord.
- Friends' running conversations pick up personality changes from updates right away.

## 2.8.0 — 2026-12-22

### Added

- **RECA on Discord.** Connect your own bot and DM RECA from anywhere while your computer is on: text, pictures, files and voice messages (transcribed locally by Whisper). See "Discord" in the README for the setup.
  - It's the same conversation as the hotkey, so you can say "send me that" at the desk and carry on from your phone. "Send me a picture of a cat" goes to your DMs; "show me" still opens a panel.
  - Requests from Discord don't show in the popup. One that arrives while RECA is busy with something from elsewhere waits its turn. DM "stop" to cancel yours; `reca cancel` stops everything.
  - Risky shell commands can't be approved from Discord, so with `ask_before_risky` on they are refused there.
  - Reminders and triggers can message you on Discord.
- **Three levels of access** by Discord user ID. Everyone is ignored unless listed. `"admin"` can do everything you can. `"friend"` gets a separate chat with web browsing and pictures, limited to 15 messages a day (`friend_messages_per_day`), with no access to your files, shell, desktop, memory, conversations, account details or home network.
- `reca discord-token` and `reca friends-token` save the tokens in files only you can read.
- The popup renders Markdown: bold, italic, strikethrough, `code`, code blocks, lists and checkboxes. Replies used to have it stripped. Errors are still shown exactly as they are.

### Changed

- Double-tapping the hotkey cancels only what was asked at the computer.

## 2.7.18 — 2026-12-21

### Added

- You can pick a model's version: say "switch to Sonnet 5.6", or write `model = "sonnet 5.6"` in the config. `sonnet` alone still means the version your installed Claude Code defaults to, which can trail the newest one.

### Changed

- RECA tries a model before switching to it by voice. One that doesn't work is reported and the old model stays, instead of leaving RECA unable to answer. The confirmation names the exact version.

## 2.7.17 — 2026-12-21

### Fixed

- Changing the popup's style or accent colour (including via the agent) now takes effect live without making the popup disappear until RECA restarts. Switching to or from `clear` (which still restarts for a different Wayland layer namespace) also maps the restarted popup immediately when a state is already active.

## 2.7.16 — 2026-12-21

### Changed

- When you start speaking on another monitor while a reply still waits on the first one, the popup moves over to you instead of listening on the other screen.

## 2.7.15 — 2026-12-21

### Changed

- A reply's edge brightens and dims smoothly when the pointer moves over and off it, as in the Qt popup, instead of switching at once.

## 2.7.14 — 2026-12-21

### Fixed

- RECA never gives up on the popup for good. After five quick failures (or if the popup binary couldn't be started at all, as can happen for a moment while a rebuild replaces it) it used to run without a popup until RECA restarted; now it keeps trying once a minute and restores what should be on screen when the popup is back. A style change retries at once.

## 2.7.13 — 2026-12-21

### Changed

- Floating panels follow `[popup] accent`: primary buttons (the approval panel's Allow too) and focus rings use your accent colour instead of always RECA blue. Panels the agent styles as whole documents keep their own look.

## 2.7.12 — 2026-12-21

### Changed

- The popup uses noticeably less CPU while it's on screen: about 22% of a core instead of 31% while RECA works, and 13% instead of 21% while you speak (on a 100 Hz monitor).
  - Animation is paced at 60 frames a second instead of following the monitor's refresh rate; the motion is soft enough that it looks the same.
  - Microphone levels (25 a second) update the waveform's targets without forcing a frame each.
  - Rune no longer eases the popup's hand-animated values a second time on its own springs, so transitions follow their intended curves exactly.
  - RECA's star shapes are parsed once per accent colour instead of every frame.
- `RECA_POPUP_FPS=1` makes `reca-popup` print its frame rate, for tuning.

## 2.7.11 — 2026-12-21

### Fixed

- A password copied from a password manager no longer reaches the agent. KeePassXC and others mark such copies with `x-kde-passwordManagerHint` so clipboard tools leave them alone; `clipboard_get` and `desktop_status` (which the agent calls often) used to read them like any other text and send them along.

## 2.7.10 — 2026-12-21

### Changed

- The spark's glow keeps the strength it had since 2.7.2 and breathes with the big star (between 45% and full), like the Qt popup's glow. With the 2.7.4 dim fix it had become noticeably fainter.

## 2.7.9 — 2026-12-21

### Fixed

- The popup appears on the monitor you're working on again (Hyprland's focused monitor), as the Qt popup did. Since the move to Rune it always used the primary display. The daemon names the focused monitor when the popup appears, and the popup finds that output by its connector name.

## 2.7.8 — 2026-12-21

### Fixed

- The popup decides when to map and unmap its layer surface on its event thread, in order with the fade-out. Before, a state arriving just as a dismissed bubble finished fading (pressing the hotkey right after clicking a reply away) could be hidden by the late unmap and stay invisible for the whole recording.

## 2.7.7 — 2026-12-21

### Fixed

- When Claude Code couldn't start (or stopped taking input), the spark kept spinning forever and the error never showed. The agent now also reports that it's no longer busy, so the error appears in the bubble.
- After Claude Code exited or a task was cancelled with a settings change pending, the next turn restarted Claude Code once more for nothing (re-sending the conversation).

### Changed

- The tool badge pops in with a little bounce again, like the Qt popup's.

## 2.7.6 — 2026-12-21

### Changed

- Brought back two touches the Qt popup had: the glass pops up from its bottom edge with a slight overshoot instead of growing from the middle of its halo, and the spark springs in the same way when RECA starts working.

### Added

- Long replies show a slim scroll thumb on the bubble's right edge again, brighter while the pointer is over it.

## 2.7.5 — 2026-12-21

### Fixed

- The reply bubble fits its words. It measured the text at the width it had guessed, so narrow letters got a bubble with wide empty ends and wide text (capitals, kaomoji) wrapped onto a second line it didn't need. An invisible copy of the reply now finds its natural width.
- Reply text waits a little longer for the bubble to grow, so it never fades in clipped at the edges.

## 2.7.4 — 2026-12-21

### Fixed

- The popup's cross-fades work again. Rune's `dim` only reaches children added before it, so the listening, working and reply contents popped in and out instead of fading, and the spark's glow was never dimmed.
- The glass now fades in and out with the popup (custom shaders ignore `dim`, so the opacity goes in as a shader uniform). Before, a dismissed reply stayed fully opaque, shrank toward the listening pill and then vanished.
- A dismissed reply keeps its words and shape while it fades out, instead of blanking the text and morphing first. An error keeps its warning colour while it fades into the next state.
- The incoming state waits for the outgoing one to fade and for the pill to make room, so the waveform, spark and reply text never sit on top of each other or show up clipped mid-morph.
- The hands-free edge eases in and out.
- A freshly started popup (after a restart or a style change) waits for the glass shader to compile instead of showing words with no glass behind them.
- Text highlighted in a password manager stays private after you switch windows: the selection's privacy is now decided by the window it was made in, not only the window focused when you speak.
- A one-time reminder set for a moment that has already passed is refused with the current time, so the agent picks the right day instead of firing it at once.
- `set_appearance` shows the settings badge while it runs.

### Added

- `reca-popup` can render offscreen previews for development (`--features preview`, then `RECA_POPUP_PREVIEW=1 … --scene reply --snap out.png`, or `--scene tour --frames …` to step through every transition).

## 2.7.3 — 2026-12-21

### Fixed

- Added an explicit CSS font fallback chain (`Inter, DejaVu Sans, Noto Sans Symbols 2, Noto Sans CJK JP, Unifont`) on reply text so kaomoji, symbols, and CJK punctuation (`(･ω･)`, `(◕ω◕)`, `★`, etc.) render cleanly instead of tofu boxes.

## 2.7.2 — 2026-12-21

### Fixed

- Stacked listening, working, and reply layers with absolute positioning so the spark and waveform stay centered during cross-fades instead of shifting side by side.
- Replaced the flat circular spark backdrop with a Gaussian-blurred star glow (`El::blur`).
- Kept the animation frame driver active for the full duration of state transitions (pill morphs, fade-ins/outs, voice glow, waveform bars, badge linger/swap) so transitions stay smooth and never stall mid-frame.
- Added `fontconfig` and `icu` to `RECA_POPUP_LD_LIBRARY_PATH` so system fallback fonts render Unicode/CJK/kaomoji glyphs instead of tofu boxes.
- Added bottom padding inside the layer surface and kept the speaking halo's outer alpha below Hyprland's `ignore_alpha = 0.25` threshold so the glow never clips at the bottom edge or forms a hard blur ring.

## 2.7.1 — 2026-12-21

### Fixed

- Fixed `reca-popup` failing to start under `systemd --user` on NixOS (`libwayland-client.so.0 could not be loaded`) by embedding the Wayland, `libxkbcommon`, and Vulkan library paths in `reca-popup`'s `RUNPATH` and passing `RECA_POPUP_LD_LIBRARY_PATH` when spawning it.

## 2.7 — 2026-12-21

### Changed

- Rebuilt `reca-popup` on [Rune](https://github.com/anomalyco/rune) (pure Rust, native Wayland `wlr-layer-shell`, direct Vulkan) instead of Qt Quick + `LayerShellQt`.
- All 23 frosted-glass styles, 11 animated decorations, specular/hairline/holo rims, soft shadows, and the voice-activity speaking halo now render in a single WGSL fragment shader (`reca-popup/src/glass.wgsl`).
- `reca-popup` now builds as part of the Cargo workspace (`reca-popup/`) with no Qt/C++/`LayerShellQt` dependency; `reca-panel` stays on QtWebEngine.

## 2.6 — 2026-12-20

### Added

- Popup styles: `[popup] style` picks how the glass looks, and changes apply right away.
  - Plain: `classic` (the look so far and the default), `smoked`, `midnight` (tinted with the accent), `frost`, `solid`, `graphite`, `obsidian`, `slate`, `mist`.
  - Glass: `liquid` (a lit rim and a refraction band), `clear` (the same without blur behind it), `holo` (a slowly turning iridescent rim).
  - Alive: `aurora`, `grain`, `starlight`, `tide`, `bubble`, `shimmer`, `ember`, `retro`, `lava`, `prism`, `fireflies`. Their animations pause while the popup is hidden.
- `[popup] accent`: the colour of the spark, the speaking glow, the hands-free edge, the tool badges and the accent-aware styles. RECA blue (`#3B82F6`) stays the default.
- The agent can change both when you ask (`set_appearance`).

## 2.5.3 — 2026-12-20

### Added

- While you're recording, the pill's edge lights up blue with a soft glow when you actually speak, like a voice chat's speaking ring. The threshold follows your room's noise floor, so steady background noise stops counting. The glow fades in quickly, holds through short pauses and fades out slowly. In hands-free mode the thin blue edge stays and the glow adds to it.

## 2.5.2 — 2026-12-20

### Changed

- The listening box is a true pill too, matching the reply bubble.

## 2.5.1 — 2026-12-20

### Changed

- The reply bubble is a true pill with round ends instead of flatter squircle ends. Taller replies keep large round corners that stay clear of the text, and scrolling ones use slightly tighter corners so the scroll thumb fits. The listening box keeps its squircle shape.

## 2.5 — 2026-12-20

### Added

- Spoken requests carry what you're looking at: the focused window and any text you highlighted in the last two minutes, so "translate this" or "explain this error" work without a screenshot. RECA watches the selection to know how recent it is, and never sends selections from password managers. New `[context]` settings: `window` and `selection_seconds`.
- A small badge on the working circle's edge shows which tool the agent is using (web, shell, files, search, screenshot, mouse and keyboard, panels, windows, music, sound, clipboard, notifications, triggers, subagents, settings). It swaps with a quick cross-fade and lingers briefly so fast tools don't make it flicker.
- Approval for risky shell commands, even with `bypassPermissions`: permanent deletes, root commands, shutting down or logging out, killing processes RECA didn't start, and destructive git wait for Allow or Deny in a panel showing the exact command. No answer within two minutes, closing the panel or cancelling the task means no, and the model is told not to work around a denial. `agent.ask_before_risky` turns it off.
- A `usage` tool: the agent can tell you how much of your 5-hour and weekly Claude limits you've used and when they reset, from the report Claude Code sends with every request. It only checks when you ask.

## 2.4.2 — 2026-12-20

### Fixed

- The mouse wheel really scrolls long replies now. Qt Wayland reports Hyprland's wheel as a touchpad, which the bubble's wheel handler ignored. Each wheel notch moves three lines; touchpad swipes follow the fingers.

## 2.4.1 — 2026-12-20

### Fixed

- Scrolling a long reply works: resetting the scroll position for a new reply no longer disconnects the wheel from the text.

## 2.4 — 2026-12-20

### Added

- `fast_mode` in `[agent]`: turns on Claude Code's fast mode for quicker replies. Fast mode is billed as extra usage, so extra usage has to be on for your Claude account. Changing it restarts the agent after the current reply, and the conversation continues.
- If Claude Code refuses fast mode (for example because extra usage is off), RECA says why once instead of quietly running at standard speed.

## 2.3.1 — 2026-12-20

### Fixed

- Long replies are no longer cut off after 8 lines. The bubble grows as tall as the popup allows, then scrolls with the mouse wheel or touchpad. Edges with more text past them fade out, and a slim thumb shows where you are. A click still dismisses it.
- The bubble's height now accounts for the reply's line spacing, so multi-line replies get even padding.

### Changed

- The agent puts answers longer than a couple of sentences (summaries, lists, text to read) in a panel and replies with a short pointer.

## 2.3 — 2026-12-20

### Added

- A soft chime (`~/Music/Sound Effects/reca-notification.mp3`, at 40% volume) when a reply arrives or a spoken request finishes. Silent trigger runs stay silent. New `[sound]` settings: `reply_chime`, `chime_volume`, `music_volume`, `soundfont`.
- Floating panels (`panel`, `close_panel`, `list_panels`):
  - the agent fills them with its own HTML, so they can show text, images, SVG drawings over images, forms or small tools
  - several can be open at once; they always float on Hyprland, don't take focus, and can be pinned to every workspace
  - they have a chosen size and a position (corners, edges, center, near the cursor or exact pixels), and panels in the same corner stack
  - buttons can run a command the agent declared, send RECA a request, start listening, close the panel, or answer a question the agent is waiting on (`wait_seconds`)
  - they get RECA's frosted dark style, with keyboard focus rings, unless the agent writes a whole document
  - links open in the browser
  - shown by a new QtWebEngine helper, `reca-panel`, which renders in software
- Music and sound effects (`play_music`, `stop_sound`): a compact score format (notes, chords, rests, triplets, velocities, drum names, all 128 General MIDI instruments), written as a MIDI file, rendered with FluidSynth and the GeneralUser GS soundfont, and played through PipeWire. It can be saved as `.mid` or `.wav`.
- Window control (`windows`, `window`): list windows; focus, close, float, tile, pin, fullscreen, move, resize, center or send one to a workspace; switch workspace. Windows are picked by address, class or title.
- Media control (`media`, `volume`):
  - MPRIS players: play, pause, play/pause, stop, next, previous, seek and status
  - master, microphone and per-app volume in percent, plus mute
- Clipboard (`clipboard_get`, `clipboard_set`): read text, copied files or images (shown to the agent); write text or a file's contents (images keep their type).
- Notifications (`notify`) for reminders that should stay in the notification center.
- `desktop_status`: the time, focused window, media, volume, clipboard, battery, panels and music in one call.
- Screenshots can capture any window, a region, or the area around the cursor.
- Intuition screen triggers: an area of the screen (the monitor, a window or a rectangle) changing, or settling down after a change, watched locally from tiny frames every 2 seconds.

## 2.2 — 2026-12-20

### Added

- Intuition: the agent can set triggers that wake it up by itself, with self-contained instructions for its future self. Trigger types:
  - times: once, daily (optionally on certain weekdays), or every N minutes
  - Hyprland windows opening, closing, gaining focus or changing title
  - processes starting or exiting
  - shell commands finishing or failing
  - files or folders changing
  - desktop notifications
- Agent tools `set_trigger`, `list_triggers` and `delete_trigger`. CLI commands `reca triggers` and `reca delete-trigger`.
- `reca install-shell-hook` adds a fish hook in `conf.d` (Home Manager's config is left alone) so command triggers can see finished commands. `reca shell-hook bash` prints a bash version.
- Safeguards:
  - watchers run only while a trigger needs them
  - event triggers have a cooldown (default 60 s, minimum 10 s)
  - repeating timers run at most every 5 minutes
  - at most 30 firings per hour (`[intuition] max_per_hour`)
  - one-time reminders missed while RECA was off still fire, marked as late
- Triggered runs show the working spark and reply only when there is something to show.

## 2.1.1 — 2026-12-19

### Changed

- Speech is recognised as English only by default (`speech.languages = ["en"]`), because Whisper often misheard Hungarian.
- RECA always replies in English.

## 2.1 — 2026-12-19

### Added

- Computer use: the agent can press keys and chords (`ctrl+shift+t`, `super`), hold and release keys and mouse buttons across steps, type any text (accents and emoji too, whatever the keyboard layout), move, click, double-click, scroll, drag, and modifier-click. Input goes through Wayland virtual keyboard and pointer devices owned by the daemon.
- Mouse coordinates are pixels of the agent's latest screenshot, and every action can return a fresh screenshot to check the result in the same step.
- While the agent is in control, the cursor's outline turns RECA blue: a recoloured copy of your XCursor theme (Bibata-Modern-Classic) is switched in with `hyprctl setcursor`. Control is handed back shortly after the task ends, when cancelled, or after 20 idle seconds, and anything still held is released.
- `[computer]` settings: `enabled`, `blue_cursor`, `cursor_theme`, `cursor_size`, `cursor_color`.

### Changed

- The popup is a true squircle: full-height superellipse ends while listening, with the same corners on reply bubbles.
- Replies never show sources or links: the agent is told not to add them, and any that slip through are removed.

## 2.0 — 2026-12-19

RECA is now a voice-summoned personal computer assistant instead of a terminal chat app. RECA 1.x is preserved at the `reca-1-tui-final` tag.

### Added

- Hold Right Ctrl to talk. Speech is transcribed locally by Whisper (large-v3-turbo on Vulkan), and the model stays loaded while RECA runs.
- Tap to record hands-free. Using the key as a modifier discards the recording. Hold the key while RECA works to add a follow-up, and double-tap to cancel.
- A frosted-glass popup (Qt Quick, layer-shell, Hyprland blur applied at runtime): a squircle with a live waveform while listening, a circle with RECA's twinkling blue spark while working, and the same glass as a reply bubble that stays until clicked.
- Claude Code is the agent, using the user's own Claude login. It has built-in tools for files, shell, web, images and subagents, and its own home and personal memory.
- RECA's own MCP tools: a screenshot of the focused monitor, the active window or all monitors in about 50 ms, plus settings tools for changing the hotkey and the model.
- `~/.config/reca/config.toml` with live reload. Auto-detection is limited to the configured languages (Hungarian and English by default).
- `reca toggle`, `reca cancel`, `reca ask`, `reca screenshot`, `reca download-models` and `reca install-service` (a systemd user service).

### Changed

- The default model is Sonnet at low effort, and conversations restart after an hour of inactivity to save usage limits. Memory carries over.

### Removed

- The terminal chat interface, OpenRouter and Codex providers, Recall, Study Mode, and `reca-bs`.

## Unreleased (1.x, never released)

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
