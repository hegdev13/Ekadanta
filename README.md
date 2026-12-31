# Ekadanta

Local speech to text for Mac and Windows. Dictate into any app, or transcribe a meeting without a bot joining the call. Audio stays in memory, is never saved, and never leaves your computer.

**Status:** early. Dictation and meetings work on Mac, and transcripts still contain mistakes: expect about one word in five to be wrong in casual Indian English, and one in six on a Hinglish phone call. The Windows version builds and passes automated tests, but nobody has tried it on a real PC yet.

## Use it

**Dictate:** hold **Ctrl+Shift+Space**, speak, then let go. In **Settings** you can choose another shortcut, or press once to start and again to finish. The text is typed into the active app without hesitations such as "um" or false starts. On a Mac, if you press once to start, it appears there while you speak, and the last few words are corrected as you go. You can click somewhere else or change a word at any time: once you stop, Ekadanta goes on at the cursor and leaves everything before that as it is. If nothing there takes text, such as a button or a page with no text box, your words wait on the pill until you click into one. If you finish before that, they go to the clipboard and the pill says Copied. If you hold the shortcut, and on Windows, a small pill shows your words until you finish. Technical words such as RAM, JSON or Postgres are favoured over similar ordinary ones, and on the **Words** page you can add your own names and terms. The pill's dot is green while it listens. Point at the dot to get a cross, which cancels the dictation, as Esc does. To move the pill, open Ekadanta from the menu bar or tray and drag it to any screen edge.

With Bluetooth headphones, dictation uses the computer's own microphone, which starts at once instead of after a second or two. Choose another under **Microphone** in **Settings**.

To find your last dictations again, turn on **Keep** in the Ekadanta window. They are saved only on your computer.

**Meetings:** when a call starts, Ekadanta offers to take notes. You can also press **Take notes** on its **Meetings** page. It notices calls by asking the system which app is using the microphone; turn that off in **Settings**. It transcribes your microphone ("Me") and the computer's sound ("Them"). On a Mac, in the Zoom app, it writes the name of whoever is speaking instead of "Them". Your notes and the transcript stay in the app, on the **Meetings** page, where you can read, copy or delete them. You can give them a title afterwards. Wear headphones, or the other side can appear twice. Tell people you're transcribing; in some places the law requires it.

**Models:** on the **Models** page you choose what reads English. TinyASR is the default: small (71 MB) and quick, with words about half a second behind your voice. Parakeet (108 MB) gets more of Indian English right, about 1 word in 6 wrong against 1 in 5, but shows words about a second behind. Switching keeps your words and settings, and the first switch downloads the model.

**Previews:** turn on **Show previews** in **Settings** to see mock-ups of what may come later: AI summaries of meetings and connections to to-do apps. Nothing on those pages works or connects yet.

**Hinglish:** choose it under **Language** on the **Models** page if you mix Hindi and English, in dictation or in meetings. Hindi is written in Hindi script, and English in English letters; a few English words said in the middle of Hindi come out in Hindi script too. Ekadanta checks the language after each second of speech and at each pause, so a sentence in the other language can start out wrong and correct itself.

The first launch downloads the English speech model (35 MB). Choosing Hinglish downloads another 36 MB, and choosing Parakeet 108 MB. After that, Ekadanta works offline.

## Permissions

macOS asks for each one the first time it is needed, and **Settings** shows where each one stands. If you build Ekadanta yourself, a rebuild can leave an old approval that looks on but no longer works: remove Ekadanta from that list and add it again.

| Permission | Used for | Without it |
|---|---|---|
| Microphone | Hearing you, only while you dictate or record a meeting | Nothing can be transcribed |
| Device Control and Data Access (called Accessibility before macOS 27) | Typing the text into the app you're using, and seeing who is speaking in Zoom | Dictated text goes to your clipboard to paste yourself, and other people are called "Them" |
| System Audio Recording | Hearing the other side of a meeting | Meetings contain only your side |

Ekadanta does not need to record your screen or read your clipboard, and it needs no administrator rights. While it types as you speak on a Mac, it counts key presses and clicks, never which ones, and looks at the text right before the cursor, to see whether it is still what it typed. Windows has only the microphone setting, which is usually already on.

## Build it

You need Rust and Node, plus Xcode on Mac, or the Visual Studio C++ build tools on Windows. Run from the project folder:

```bash
npx @tauri-apps/cli@2 build --bundles app
```

On Windows, use `--bundles nsis`.

## Credits

Speech recognition by [TinyASR](https://github.com/dkaraush/tinyasr) and [its models](https://huggingface.co/TelegramMessenger/TinyASR) (Apache-2.0), and by [Parakeet TDT-CTC 110M](https://huggingface.co/nvidia/parakeet-tdt_ctc-110m) by NVIDIA ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), converted to ONNX and quantized by the sherpa-onnx project. They detect speech with [Silero VAD](https://github.com/snakers4/silero-vad) (MIT), which also runs on [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0) here.

Ekadanta is MIT licensed.
