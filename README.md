# Ekadanta

Local speech to text for Mac and Windows. Dictate into any app, or transcribe a meeting without a bot joining the call. Audio stays in memory, is never saved, and never leaves your computer.

**Status:** early. Dictation and meetings work on Mac, and transcripts still contain mistakes: expect about one word in seven to be wrong in Indian English, and one in five on a Hinglish phone call. The Windows version builds and passes automated tests, but nobody has tried it on a real PC yet.

## Use it

**Dictate:** hold **Ctrl+Shift+Space**, speak, then let go. In **Settings** you can choose another shortcut, or press once to start and again to finish. A small pill shows your words as you speak, and the finished text is typed into the active app without hesitations such as "um" or false starts. On a Mac, if you press once to start, your words are typed straight into the active app while you speak, and corrected as you go. Press a key or click, and it stops correcting, so your own text is safe. Technical words such as RAM, JSON or GitHub are favoured over similar ordinary ones. Its dot is green while it listens. Point at the dot to get a cross, which cancels the dictation, as Esc does. To move the pill, open Ekadanta from the menu bar or tray and drag it to any screen edge.

With Bluetooth headphones, dictation uses the computer's own microphone, which starts at once instead of after a second or two. Choose another under **Microphone** in **Settings**.

To find your last dictations again, turn on **Keep** in the Ekadanta window. They are saved only on your computer.

**Meetings:** when a call starts, Ekadanta offers to take notes. You can also press **Take notes** on its **Meetings** page. It notices calls by asking the system which app is using the microphone; turn that off in **Settings**. It transcribes your microphone ("Me") and the computer's sound ("Them"). On a Mac, in the Zoom app, it writes the name of whoever is speaking instead of "Them". Your notes and the transcript stay in the app, on the **Meetings** page, where you can read, copy or delete them. You can give them a title afterwards. Wear headphones, or the other side can appear twice. Tell people you're transcribing; in some places the law requires it.

**Hinglish:** choose it under **Language** in **Settings** if you mix Hindi and English, in dictation or in meetings. Hindi is written in English letters. English is still read by the English model. Dictated Hinglish takes 2 to 4 seconds to appear once you stop, and the first use can take 15 seconds to get ready. A Mac uses a larger model on its graphics chip. Windows uses a smaller one that makes more mistakes and writes no punctuation; it needs a processor with AVX2, which most have had since 2013.

The first launch downloads the English speech model (108 MB), and choosing Hinglish downloads another 574 MB on a Mac, or 175 MB on Windows. After that, Ekadanta works offline.

## Permissions

macOS asks for each one the first time it is needed, and **Settings** shows where each one stands. If you build Ekadanta yourself, a rebuild can leave an old approval that looks on but no longer works: remove Ekadanta from that list and add it again.

| Permission | Used for | Without it |
|---|---|---|
| Microphone | Hearing you, only while you dictate or record a meeting | Nothing can be transcribed |
| Device Control and Data Access (called Accessibility before macOS 27) | Typing the text into the app you're using, and seeing who is speaking in Zoom | Dictated text goes to your clipboard to paste yourself, and other people are called "Them" |
| System Audio Recording | Hearing the other side of a meeting | Meetings contain only your side |

Ekadanta does not need to record your screen or read your clipboard, and it needs no administrator rights. While it types as you speak on a Mac, it counts key presses and clicks, never which ones, and checks that the text before the cursor is still what it typed. Windows has only the microphone setting, which is usually already on.

## Build it

You need Rust, Node and CMake, plus Xcode on Mac, or the Visual Studio C++ build tools and LLVM on Windows. Run from the project folder:

```bash
npx @tauri-apps/cli@2 build --bundles app
```

On Windows, use `--bundles nsis`.

## Credits

Speech recognition by [Parakeet TDT-CTC 110M](https://huggingface.co/nvidia/parakeet-tdt_ctc-110m) by NVIDIA ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), converted to ONNX and quantized by the sherpa-onnx project. It runs on [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0).

Hinglish uses [Whisper-Hindi2Hinglish-Apex](https://huggingface.co/Oriserve/Whisper-Hindi2Hinglish-Apex) by Oriserve on Mac, converted for whisper.cpp and quantized by this project, and [Whisper Small Hinglish](https://huggingface.co/altslate/whisper-small-hinglish) by altslate on Windows. Both are Apache-2.0 and based on OpenAI's Whisper. They run on [whisper.cpp](https://github.com/ggml-org/whisper.cpp) (MIT).

Ekadanta is MIT licensed.
