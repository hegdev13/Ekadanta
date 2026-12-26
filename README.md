# Ekadanta

Local speech to text for Mac and Windows. Dictate into any app, or transcribe a meeting without a bot joining the call. Audio stays in memory, is never saved, and never leaves your computer.

**Status:** early. Dictation works on Mac. Meetings pass automated tests but have not been tried in a real call yet. The Windows version builds and passes automated tests, but nobody has tried it on a real PC yet.

## Use it

**Dictate:** hold **Ctrl+Shift+Space**, speak English, then let go. To press once to start and again to finish instead, change **Shortcut** in the Ekadanta window. A small pill appears; start talking when its bars turn orange. That can take a second or two with Bluetooth headphones. To move it, open Ekadanta from the menu bar or tray and drag the pill to any screen edge.

**Meetings:** open Ekadanta and press **Start meeting**. It transcribes your microphone ("Me") and the computer's sound ("Them"), and saves your notes and the transcript as Markdown in the `Ekadanta` folder in your home folder. Wear headphones, or the other side can appear twice. Tell people you're transcribing; in some places the law requires it.

- The first launch downloads the speech model (111 MB). After that, Ekadanta works offline.

## Permissions

macOS asks for each one the first time it is needed.

| Permission | Used for | Without it |
|---|---|---|
| Microphone | Hearing you, only while you dictate or record a meeting | Nothing can be transcribed |
| Accessibility | Typing the text into the app you're using | Dictated text goes to your clipboard to paste yourself |
| System Audio Recording | Hearing the other side of a meeting | Meetings contain only your side |

Ekadanta does not need to record your screen, watch your keyboard or read your clipboard, and it needs no administrator rights. Windows has only the microphone setting, which is usually already on.

## Build it

You need Rust and Node, plus Xcode on Mac or the Visual Studio C++ build tools on Windows. Run from the project folder:

```bash
npx @tauri-apps/cli@2 build --bundles app
```

On Windows, use `--bundles nsis`.

## Credits

Speech recognition by [Moonshine](https://github.com/moonshine-ai/moonshine) (MIT), running on [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0). Ekadanta is MIT licensed.
