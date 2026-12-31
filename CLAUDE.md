# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Ekadanta is a tray app for Mac and Windows (Tauri 2, Rust, plain HTML/JS) that does local dictation and meeting transcripts. Priorities: everything runs locally, and it stays lightweight. AI summaries and an MCP server come later, and must be off by default. The only network requests are the model downloads: English on first launch, Hinglish if the user chooses it.

## Commands

Run `cargo` from `src-tauri/`. If Rust came from Homebrew, first put it on the path: `export PATH="/opt/homebrew/opt/rustup/bin:$PATH"`.

```bash
cargo test -- --nocapture                # all tests, with transcripts and timings
cargo test mixes_channels_to_mono        # one test
cargo clippy --all-targets -- -D warnings
cargo fmt
npx @tauri-apps/cli@2 build --bundles app   # from the repo root; app lands in src-tauri/target/release/bundle/macos
```

The speech tests download the models (71 MB) into `src-tauri/target/test-model` once, then speak sentences with the system voice (`say` on Mac, SAPI on Windows) and check the transcript.

## How it fits together

- `main.rs` owns the tray, the on-demand window and shared `Status`. The `App` trait is what other modules use to reach the interface.
- `settings.rs` holds every choice made in the window, in one JSON file; a control in `ui/index.html` names the setting it changes in `data-setting`. `shortcut.rs` registers the chosen shortcut, and Esc while dictating. It lets go of the shortcut while a new one is recorded, or the window would never see those keys.
- `permissions.rs` reports what the system allows right now. The window asks every two seconds, because it changes outside the app. macOS has no public way to ask about computer audio, so that one uses a private function, looked up at run time.
- `calls.rs` checks every two seconds which apps are using the microphone and speakers, and offers to take notes when a known one uses both. On Windows it reads this from the registry, which only covers the microphone.
- `history.rs` keeps the last dictations, only if the user turned that on.
- `dictation.rs` runs a thread that turns shortcut events into record, transcribe and type. While recording it wakes every 70 ms to hand new sound to `Live` (in `transcribe.rs`) and update the pill. `tidy.rs` removes hesitations and false starts. `typing.rs` types the text; it is not pasted, because reading the clipboard to restore it is a separate macOS permission. On Mac in toggle mode it also types while the user speaks: the words `Live` calls steady, corrected by deleting back to the first difference, at most 60 characters. It must never delete anything else. So when the user presses a key or clicks, what stands there is theirs from then on: `Typed` waits until they have stopped for 0.7 seconds, then types only the words said after the last one, wherever the cursor is. Words carry the time they were said, because that is how it finds the place to go on. It also compares the text before the cursor where the active app tells. Chrome tells only once something has asked it for its role; Safari takes half a second the first time. When the cursor is on a button, a link or a page with no text box, browsers would hand the keys to the page, so nothing is typed: the words wait on the pill, and at the end go to the clipboard. In toggle mode it stops when the second press is released, so the keys are up before typing.
- `transcribe.rs` reads speech with TinyASR, which is written in Rust: one model for English, and for Hinglish also one for Hindi and a small one that tells the language. The user can choose Parakeet (through sherpa-onnx) for English instead; it reads finished clips only, so `Rereader` reads the speech since the last pause again every 0.3 s and makes it look like TinyASR's live events. Both favour the user's own words (`Setup`, from the Words page) before the built-in ones. Each dictation has a thread that feeds TinyASR's live mode, which revises its latest words about three times a second; `Steady` picks the ones worth typing. Meetings read finished clips instead, on the one thread that loads the models on first use and unloads them after 5 idle minutes. The Hindi model leaves out nearly all English, so in Hinglish each stretch between pauses goes to the model for its language, and a dictation reads the latest stretch again when the language turns out to be the other one. That check leans towards English, because Indian English often sounds like Hindi to it. How sure a model is of its words is a poor sign of the language: it sent 28% of real Indian English to the Hindi model, against 7% now. Clips get a little silence on both sides, or some that begin in the middle of a word come back empty. The models favour the technical words in `words.txt`, 64 at most, which took them from 72% to 88% right in English; favouring them more makes ordinary speech worse. A wider search and evening out the volume gain nothing. Every way of quitting ends in `RunEvent::Exit`, which saves the meeting and then closes the model. That runs on the interface's own thread, so nothing in it may wait for the interface.
- `audio.rs` picks the microphone (dictation avoids Bluetooth ones unless chosen, because they take over a second to wake) and records it, or the computer's sound by opening the output device as an input. It keeps the device's own sample rate; `transcribe.rs` converts to 16 kHz.
- `meeting.rs` runs one thread per meeting that polls both sources every half second. Each has its own `Splitter` (in `transcribe.rs`), which cuts live audio into clips and fills gaps with silence so timestamps stay right. Clips join speech across pauses of up to 2 seconds, because a model makes more mistakes in fragments; until a clip is complete it is read again every 8 seconds of new speech and replaces its own lines, but only while the window is open, because this triples the work. Both sides share the one speech model. Each meeting is a JSON file in the app's data folder, rewritten as the meeting goes, and only the window shows it; the window asks for a title once the meeting is over.
- `people.rs` reads who is in a Zoom call from the labels Zoom gives screen readers (Mac only). Zoom never says who is talking, but it puts that person's tile last. `meeting.rs` keeps that order over time and works out names from it each time it shows or saves the lines, so early ones improve. Nothing marks the user's own tile either: it is the one that is last while only the microphone hears speech.
- `overlay.rs` is the floating pill (`ui/overlay.*`). It shows only while dictating (click-through except on its dot, which turns into a cross when the pointer is near, because a click could move focus and break typing) or while the main window is open (draggable). While dictating its window has room for the bubble of words; the rest is transparent. A thread follows the pointer while it is shown, because the page hears nothing while clicks pass through. On Mac the window is kept hidden between uses so it appears at once.
- `ui/` has no build step. It listens for `status` events and calls the commands in `main.rs`. The AI and Connectors pages are mock-ups with nothing behind them, shown when **Show previews** is on or in a debug build. New Tauri APIs used there need a permission in `capabilities/main.json`.

To see diagnostics from the real app, start it with `open --stderr /tmp/ekadanta.log path/to/Ekadanta.app`. Running the binary directly makes macOS apply the terminal's permissions instead. Each dictation logs its length, loudness and character count, never its words.

## Easy to get wrong

- On macOS, key presses are sent at session level. Sent any earlier, they count as the user's own, and live typing would wait for the user after its own first word.
- TinyASR ignores every word after the 64th, without a warning: the user's words come first, then `words.txt`. Only list what is heard wrong without it. Parakeet can only favour words written in plain ASCII.
- The `tinyasr` on crates.io is older and GPL-licensed. Use the pinned GitHub version, which is Apache-2.0. Its models are pinned too, in `model.rs`.
- Mac builds use the hardened runtime. Without `Entitlements.plist`, macOS silently feeds the app zeros instead of microphone audio and may never ask for permission.
- Creating a window inside an event handler can deadlock on Windows, so `show_window` uses its own thread.
- macOS also sends silence, not an error, when computer-audio recording is denied. Windows sends nothing at all while the computer is quiet.
- Bluetooth microphones send pure silence for a second or more after opening, and can change sample rate. Speech labelled 44.1 or 48 kHz that is really 16 kHz sounds loud but is never recognised, so `Recording::is_stale` also checks the rate.
- Mac builds are ad-hoc signed unless `APPLE_SIGNING_IDENTITY` names a certificate. This Mac has a self-signed one: build with `APPLE_SIGNING_IDENTITY="Ekadanta Dev"` so permissions survive rebuilds. After an ad-hoc rebuild, the permissions already given stop working. System Settings can still show the switch on; the entry has to be removed and added again.
- macOS 27 renamed the Accessibility permission to "Device Control and Data Access".
- Don't generate speech samples with several `say` processes at once: some voices come out damaged and look like model errors.
