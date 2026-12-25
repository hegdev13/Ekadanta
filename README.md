# Ekadanta

Local speech to text for Mac and Windows. Hold a shortcut, speak, and your words appear in the app you're using. Audio stays in memory, is never saved, and never leaves your computer.

**Status:** early. Dictation is being tested on Mac. Windows is untested. Meeting transcripts come next.

## Use it

Hold **Ctrl+Shift+Space**, speak English, then let go.

- The first launch downloads the speech model (111 MB). After that, Ekadanta works offline.
- On Mac, allow **Microphone** and **Accessibility** when asked. Accessibility is what lets it paste for you.
- Ekadanta pastes through the clipboard, then puts your previous clipboard text back. Copied images and files are not restored.

## Build it

You need Rust and Node, plus Xcode on Mac or the Visual Studio C++ build tools on Windows. Run from the project folder:

```bash
npx @tauri-apps/cli@2 build --bundles app
```

On Windows, use `--bundles nsis`.

## Credits

Speech recognition by [Moonshine](https://github.com/moonshine-ai/moonshine) (MIT), running on [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0). Ekadanta is MIT licensed.
