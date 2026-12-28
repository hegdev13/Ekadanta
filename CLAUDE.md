# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Ekadanta is a tray app for Mac and Windows (Tauri 2, Rust, plain HTML/JS) that does local dictation and meeting transcripts. Priorities: everything runs locally, and it stays lightweight. AI summaries and an MCP server come later, and must be off by default. The only network requests are the model downloads: English on first launch, Hinglish if the user chooses it.

## Commands

Run `cargo` from `src-tauri/`. Building needs CMake, and on Windows also LLVM, for whisper.cpp. If Rust came from Homebrew, first put it on the path: `export PATH="/opt/homebrew/opt/rustup/bin:$PATH"`.

```bash
cargo test -- --nocapture                # all tests, with transcripts and timings
cargo test mixes_channels_to_mono        # one test
cargo clippy --all-targets -- -D warnings
cargo fmt
npx @tauri-apps/cli@2 build --bundles app   # from the repo root; app lands in src-tauri/target/release/bundle/macos
```

The speech tests download both models (682 MB on Mac, 283 MB on Windows) into `src-tauri/target/test-model` once, then speak sentences with the system voice (`say` on Mac, SAPI on Windows) and check the transcript.

## How it fits together

- `main.rs` owns the tray, the on-demand window and shared `Status`. The `App` trait is what other modules use to reach the interface.
- `settings.rs` holds every choice made in the window, in one JSON file; a control in `ui/index.html` names the setting it changes in `data-setting`. `shortcut.rs` registers the chosen shortcut, and Esc while dictating. It lets go of the shortcut while a new one is recorded, or the window would never see those keys.
- `permissions.rs` reports what the system allows right now. The window asks every two seconds, because it changes outside the app. macOS has no public way to ask about computer audio, so that one uses a private function, looked up at run time.
- `calls.rs` checks every two seconds which apps are using the microphone and speakers, and offers to take notes when a known one uses both. On Windows it reads this from the registry, which only covers the microphone.
- `history.rs` keeps the last dictations, only if the user turned that on.
- `dictation.rs` runs a thread that turns shortcut events into record, transcribe and type. While recording it wakes every 70 ms to feed new sound to `Live` (in `transcribe.rs`) and update the pill. `tidy.rs` removes hesitations and false starts. `typing.rs` types the text; it is not pasted, because reading the clipboard to restore it is a separate macOS permission. On Mac in toggle mode it also types while the user speaks: words that two readings in a row agree on, corrected by deleting back to the first difference. It must never delete anything else, so it stops correcting once the user presses a key or clicks, and compares the text before the cursor where the active app tells (browsers don't). In toggle mode it stops when the second press is released, so the keys are up before typing.
- `transcribe.rs` runs the one thread that owns the model: Parakeet through sherpa-onnx for English, a Whisper tuned for Hinglish through whisper.cpp for Hinglish: large turbo on Mac, small on Windows, where a processor alone can't keep up with the large one. With Hinglish chosen both are in memory: Parakeet reads each clip first, and Whisper takes over when Parakeet is unsure of its words, which is how Hinglish sounds to it. For clips up to 15 seconds Whisper gets a 15-second window instead of 30, which halves the work; a smaller one, even one that fits the clip, or a longer clip that nearly fills a cut window, makes it write nonsense, and so does turning off its retries. Beam search doubles the time and gains nothing. Both models favour the technical words in `words.txt`, which took technical words from 71% to 85% right in English: Parakeet through the engine's hotwords, which need beam search there, and Whisper by raising the scores of their tokens, because listing them in its prompt makes it repeat itself. Favouring them more makes Parakeet drop the ends of sentences. It loads on first use and unloads after 5 idle minutes. Clips over 15 seconds are split at pauses, with padding because the voice detector reacts late and clips first words. `Live` rereads the latest words as more arrive, and settles what comes before a pause once there are over 15 seconds, so stopping stays quick. Every way of quitting ends in `RunEvent::Exit`, which saves the meeting and then closes the model: exiting while it works crashes. That runs on the interface's own thread, so nothing in it may wait for the interface. The speech engine takes `engine.config`, written beside the model each time it loads, because by default it never gives memory back.
- `audio.rs` picks the microphone (dictation avoids Bluetooth ones unless chosen, because they take over a second to wake) and records it, or the computer's sound by opening the output device as an input. It keeps the device's own sample rate; `transcribe.rs` converts to 16 kHz.
- `meeting.rs` runs one thread per meeting that polls both sources every half second. Each has its own `Splitter` (in `transcribe.rs`), which cuts live audio into clips and fills gaps with silence so timestamps stay right. Clips join speech across pauses of up to 2 seconds, because the model makes far more mistakes in fragments; until a clip is complete it is read again every 8 seconds of new speech and replaces its own lines, but only while the window is open, because this triples the work. Both sides share the one speech model. Each meeting is a JSON file in the app's data folder, rewritten as the meeting goes, and only the window shows it; the window asks for a title once the meeting is over.
- `people.rs` reads who is in a Zoom call from the labels Zoom gives screen readers (Mac only). Zoom never says who is talking, but it puts that person's tile last. `meeting.rs` keeps that order over time and works out names from it each time it shows or saves the lines, so early ones improve. Nothing marks the user's own tile either: it is the one that is last while only the microphone hears speech.
- `overlay.rs` is the floating pill (`ui/overlay.*`). It shows only while dictating (click-through except on its dot, which turns into a cross when the pointer is near, because a click could move focus and break typing) or while the main window is open (draggable). While dictating its window has room for the bubble of words; the rest is transparent. A thread follows the pointer while it is shown, because the page hears nothing while clicks pass through. On Mac the window is kept hidden between uses so it appears at once.
- `ui/` has no build step. It listens for `status` events and calls the commands in `main.rs`. New Tauri APIs used there need a permission in `capabilities/main.json`.

To see diagnostics from the real app, start it with `open --stderr /tmp/ekadanta.log path/to/Ekadanta.app`. Running the binary directly makes macOS apply the terminal's permissions instead. Each dictation logs its length, loudness and character count, never its words.

## Easy to get wrong

- On macOS, key presses are sent at session level. Sent any earlier, they count as the user's own, and live typing would stop at its first word.
- One word in `words.txt` that Parakeet can't spell, such as one with a hyphen, silently turns the whole list off. `favours_technical_words` notices. Only list what is heard wrong without it: with "environment variable" in the list, the word "variable" went missing.
- Mac builds use the hardened runtime. Without `Entitlements.plist`, macOS silently feeds the app zeros instead of microphone audio and may never ask for permission.
- Creating a window inside an event handler can deadlock on Windows, so `show_window` uses its own thread.
- macOS also sends silence, not an error, when computer-audio recording is denied. Windows sends nothing at all while the computer is quiet.
- Bluetooth microphones send pure silence for a second or more after opening, and can change sample rate. Speech labelled 44.1 or 48 kHz that is really 16 kHz sounds loud but is never recognised, so `Recording::is_stale` also checks the rate.
- Mac builds are ad-hoc signed unless `APPLE_SIGNING_IDENTITY` names a certificate. This Mac has a self-signed one: build with `APPLE_SIGNING_IDENTITY="Ekadanta Dev"` so permissions survive rebuilds. After an ad-hoc rebuild, the permissions already given stop working. System Settings can still show the switch on; the entry has to be removed and added again.
- macOS 27 renamed the Accessibility permission to "Device Control and Data Access".
- Don't generate speech samples with several `say` processes at once: some voices come out damaged and look like model errors.
