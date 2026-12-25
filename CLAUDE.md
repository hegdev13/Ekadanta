# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Ekadanta is a tray app for Mac and Windows (Tauri 2, Rust, plain HTML/JS) that does local dictation, with meeting transcripts planned next. Priorities: everything runs locally, and it stays lightweight. The only network request is the first-launch model download.

## Commands

Run `cargo` from `src-tauri/`. If Rust came from Homebrew, first put it on the path: `export PATH="/opt/homebrew/opt/rustup/bin:$PATH"`.

```bash
cargo test -- --nocapture                # all tests, with transcripts and timings
cargo test mixes_channels_to_mono        # one test
cargo clippy --all-targets -- -D warnings
cargo fmt
npx @tauri-apps/cli@2 build --bundles app   # from the repo root; app lands in src-tauri/target/release/bundle/macos
```

The speech test downloads the model into `src-tauri/target/test-model` once, then speaks sentences with the system voice (`say` on Mac, SAPI on Windows) and checks the transcript.

## How it fits together

- `main.rs` owns the tray, the on-demand window, the shortcut and shared `Status`. The `App` trait is what other modules use to reach the interface.
- `dictation.rs` runs a thread that turns shortcut events into record, transcribe and paste.
- `transcribe.rs` runs the one thread that owns the model. It loads on first use and unloads after 5 idle minutes. Clips over 15 seconds are split at pauses, with padding because the voice detector reacts late and clips first words.
- `audio.rs` records at the device's own sample rate; `transcribe.rs` converts to 16 kHz.
- `overlay.rs` is the floating pill (`ui/overlay.*`). It exists only while dictating (click-through, because a click could move focus and break pasting) or while the main window is open (draggable). The page picks horizontal or vertical from the window's shape.
- `ui/` has no build step. It listens for `status` events and calls the commands in `main.rs`. New Tauri APIs used there need a permission in `capabilities/main.json`.

To see diagnostics from the real app, start it with `open --stderr /tmp/ekadanta.log path/to/Ekadanta.app`. Running the binary directly makes macOS apply the terminal's permissions instead. Each dictation logs its length, loudness and character count, never its words.

## Easy to get wrong

- On macOS, simulated key presses must be sent from the main thread, because the keyboard layout lookup requires it.
- Mac builds use the hardened runtime. Without `Entitlements.plist`, macOS silently feeds the app zeros instead of microphone audio and may never ask for permission.
- Creating a window inside an event handler can deadlock on Windows, so `show_window` uses its own thread.
- Local Mac builds are ad-hoc signed, so macOS may ask for permissions again after a rebuild.
- Don't generate speech samples with several `say` processes at once: some voices come out damaged and look like model errors.
