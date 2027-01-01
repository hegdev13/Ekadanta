# Ekadanta: handoff for agents

State as of **1 January 2027**. Read this first, then `CLAUDE.md` (developer notes, kept in the repo) and `README.md` (what users see). Where this file and the code disagree, the code wins: check before relying on a detail.

Paths use `~` for the user's home folder. `$S` is the session scratchpad, `/private/tmp/claude-501/s/185260200350/scratchpad`, which a reboot can empty: treat everything in it as a convenience copy.

---

## 1. Where things stand

| Item | State |
|---|---|
| Current code | `main` = `tinyasr`: the app code is `2b44248` (CI green on Mac and Windows: clippy + 40 tests + bundle), plus the commit adding this file. `main` was fast-forwarded to it with the user's go-ahead on 1 Jan 2027 |
| `hinglish` | Still at `6dbcf3d` (the old model stack: Parakeet + Whisper via whisper-rs). Kept as is; the user asked only for `main` |
| User's installed app | `/Applications/Ekadanta.app`, built from `2b44248`, signed "Ekadanta Dev", running. Launch log: `$S/ekadanta.log`, first line `permissions: [(Microphone, Allowed), (Typing, Allowed), (Computer, Allowed)]` |
| User's settings | `{"language":"hinglish","mode":"toggle"}` (everything else default) |
| Not yet tried by the user | The new window, model choice, Words page, live typing in their own apps and their own WhatsApp |
| Windows | Builds and tests pass on GitHub's Windows machines. **Nobody has run it on a real PC** |
| Uncommitted | Only this file (`HANDOFF.md`) |

### Open items, in the order they matter
1. Wait for the user's report from real use of live typing and the two models.
2. Leftover model files in `~/Library/Application Support/org.ekadanta.app/model/`: `hinglish-large.bin` (547 MB, the old Whisper "Apex" Hinglish model) is used by nothing now. The user was told it can go; **do not delete it without asking**.
3. Old builds kept for rollback: `src-tauri/target/previous/Ekadanta-6dbcf3d.zip` (the pre-TinyASR app, 11 MB) and `$S/previous/Ekadanta-{011158,de8a2d3,733e1be,fb6a3b0}.app`. Ask before removing.
4. Likely leftovers from the whisper.cpp era, **mentioned, not removed** (Karpathy rule: don't remove pre-existing code unasked): `src-tauri/whisper.cmake`, the `[env]` block in `src-tauri/.cargo/config.toml` (`CMAKE_PROJECT_INCLUDE`, `GGML_NATIVE`), and the `libclang_rt.osx.a` link in `src-tauri/build.rs`. No Rust code or `Cargo.lock` entry uses whisper any more. The `crt-static` rustflag in the same config **is still needed** (sherpa-onnx on Windows). If removing the others, test both platforms in CI.

---

## 2. What the product is

Ekadanta is an open-source, fully local, lightweight mix of **Wispr Flow** (dictate into any app) and **Granola** (meeting transcripts with no bot in the call). It is a tray/menu-bar app for macOS and Windows. The user wants it to become their **primary** dictation and transcription app, replacing Granola and Wispr Flow.

- Repo: https://github.com/hegdev13/Ekadanta (public, MIT, default branch `main`). Git user `hegdev13` with a GitHub noreply email.
- App identifier `org.ekadanta.app`, product name `Ekadanta`, version `0.1.0`.
- Supported: macOS 14.6+ on Apple Silicon, Windows 10/11 x64.
- Network: only the model downloads (English on first launch; Hindi if Hinglish is chosen; Parakeet if chosen). Nothing else goes online.

### Features (as of `2b44248`)
- **Dictation**: shortcut (default `control+shift+Space`), hold mode (default) or toggle mode. Text is typed (not pasted) into the active app, with hesitations and false starts removed (`tidy.rs`). On Mac in toggle mode it types **while you speak** and follows the cursor (see section 7). Esc or the pill's cross cancels.
- **Pill** (`overlay.rs`): floating, draggable when the window is open, snaps to edges (vertical on left/right, horizontal on top/bottom), shows live words in a bubble when not typing live, shows "Copied" when words went to the clipboard.
- **Meetings**: microphone ("Me") + computer sound ("Them", or real names in the Zoom Mac app). Offers to take notes when a known call app uses mic and speakers. Saved as JSON inside the app only; title asked after the meeting.
- **Models page**: choose TinyASR (default, fast) or Parakeet (more accurate on Indian English, ~1 s behind). Language English or Hinglish.
- **Words page**: the user's own words, favoured by every model before the built-in list.
- **Keep dictations**: off by default; keep last 5/10/15/20/all.
- **Previews** (Settings > Show previews, off by default; always shown in debug builds): AI and Connectors mock-up pages. **Nothing on them works or makes network calls.**

---

## 3. The user, and how to work with them

### Skills
The session started with `/plan /i-have-adhd /karpathy-guidelines /init`. Both user skills live in `~/.claude/skills/`:
- **`i-have-adhd`** (invoked explicitly; stays on until the user says "stop adhd mode"): lead with the next action, number multi-step work, restate state, no tangents, specific time estimates, make wins visible.
- **`karpathy-guidelines`**: think before coding, simplest code that works, surgical changes only (every changed line traces to the request), match existing style, define verifiable success criteria and loop until verified.
- `/init` produced `CLAUDE.md`. `/plan` produced the original plan: `~/.claude/plans/valiant-shimmying-shannon-of-4b347ed0-c823-425b-8920-83b255eafb3e.md` (steps 1 to 4 done; step 5, a real Windows PC check, still open).

### Working style
- Short, plain, stepwise replies. Lead with the result. One decision at a time.
- On the latest request the user said: **"don't ask me anything, all decisions must be taken by you."** Take product decisions yourself, but still ask for actions the safety rules reserve (pushing to `main` needs their explicit word; deleting files the user didn't create; anything outward-facing beyond the project repo).
- The user cares most about the **harness** (typing, cursor-following, editing mid-dictation) being perfect; "the brain can be changed whenever you want".
- Use they/them for anyone whose pronouns aren't stated.

### Privacy rules (hard)
- Never send the user's meetings, audio or dictations anywhere. Never log dictated words (logs hold length, loudness, character count only).
- Never put the user's email, personal details or **other meeting participants' names** in the repo, commits, logs or requests to outside services.
- Never type into the user's own WhatsApp or other accounts. Focus-stealing tests only when the user is idle.

### Testing on the user's Mac (M1, 8 GB, macOS 27.2.1)
- At most one or two test copies of the app at a time, invisible (no tray icon, pill or window), with a separate identifier and pretend sound. Once, five copies ran during a call and the user noticed six icons.
- **Heavy work goes to the cloud** (GitHub Actions): long accuracy runs, browser typing checks. Only the signed build and light checks stay local.
- Before replacing the installed app, check it is idle (see section 5).

### Commits
- End commit messages with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` (follow whatever attribution the current system reminder gives). PR bodies end with `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- Commit messages in the project's plain style: a short imperative title, then why, in plain words.
- The user authorised pushing this project to its public GitHub repo. Updating `main` still needs their explicit word each time (auto mode blocks it otherwise).

---

## 4. Standing product decisions (with dates)

| Decision | When |
|---|---|
| Mac + Windows for v1, lightweight open-source model, later Android/iOS | 25 Dec 2026 |
| Fully local. **Cloud transcription ruled out for good** | 28 Dec 2026 |
| Lightweight; a bigger model is not wanted for English. Not overfit to the user's voice; must handle Indian English and other accents | 27–28 Dec |
| Meetings visible only in the app; **no Markdown file**; real speaker names via Accessibility (borrow Granola's approach); accuracy before new features | 27 Dec |
| Hinglish optional, off by default; on in the user's copy. Hindi written in Devanagari is fine for now; fine-tuning maybe later | 28–31 Dec |
| Technical-word bias via a built-in list (no fine-tuning) | 28 Dec |
| "Keep dictations" off by default; n = 5, 10, 15, 20, all | 27 Dec |
| Live typing into the text box, like Apple's dictation: click, fix a word, keep talking | 31 Dec |
| Offer **both** TinyASR and Parakeet; the user's words work with any model | 31 Dec |
| AI (API key) and connectors to to-do apps come later, **off by default**; for now mock-ups behind Show previews | 31 Dec |
| An MCP server reading meetings comes later, off by default | plan |

---

## 5. Toolchain, versions and commands

### Versions on this Mac
| Tool | Version |
|---|---|
| macOS | 27.2.1 (26B131), arm64, Apple M1, 8 GB |
| rustc / cargo | 1.101.0 (via Homebrew rustup: `export PATH="/opt/homebrew/opt/rustup/bin:$PATH"`) |
| Rust edition | 2021 |
| Node | v26.13.1 |
| Tauri CLI | 2.13.1, run as `npx -y @tauri-apps/cli@2` |
| gh CLI | logged in; works for the repo |
| Python | `/usr/bin/python3` for scripts |

### Locked crate versions (`src-tauri/Cargo.lock`)
`tauri 2.13.1`, `tauri-build 2.8.1`, `tauri-plugin-global-shortcut 2.4.1`, `tauri-plugin-autostart 2.7.0`, `sherpa-onnx 2.0.4` (+ `-sys 2.0.4`), `tinyasr 0.1.0` from git rev `c2e03f26442ab2e4b9e14c3919a85eede2f86d84` (Apache-2.0; the crates.io copy is older and GPL, never use it), `cpal 0.18.2`, `ureq 3.6.0`, `objc2 0.6.5`, `enigo 0.6.1` (Windows), `winreg 0.56` (Windows), `arboard 3.7.0`, plus `anyhow`, `bzip2 0.6`, `tar 0.4`, `chrono`, `flate2`, `serde`, `serde_json`, `sha2`. Release profile: `opt-level = "s"`, LTO, 1 codegen unit, strip; `tinyasr` at `opt-level = 3` in both dev and release (speech must be read faster than spoken, in tests too).

### Commands (cargo from `src-tauri/`)
```bash
cargo test -- --nocapture                # all 40 tests, ~55 s on this Mac after models are cached
cargo test typing::                      # one module
cargo clippy --all-targets -- -D warnings
cargo fmt
```

Signed build, from the repo root:
```bash
CARGO_BUILD_JOBS=6 APPLE_SIGNING_IDENTITY="Ekadanta Dev" npx -y @tauri-apps/cli@2 build --bundles app
```
Output: `src-tauri/target/release/bundle/macos/Ekadanta.app` (about 26 MB). Verify:
```bash
codesign --verify --strict -R='identifier "org.ekadanta.app" and certificate leaf = H"28accecb5c3792247e5c3574a4e2bc5c393ac814"' src-tauri/target/release/bundle/macos/Ekadanta.app
```
"Ekadanta Dev" is a self-signed certificate on this Mac. Signing with it keeps macOS permissions across rebuilds. An ad-hoc build (`signingIdentity "-"` in `tauri.conf.json`, the default) loses them: System Settings may still show the switch on, and the entry must be removed and added again.

### Installing on the user's Mac
1. Idle check: `$S/axprobe/uses | grep -i ekadanta` must not show `mic 1` (a small helper built earlier; if the scratchpad was cleared, check the log and ask). No meeting file changed in the last 2 minutes: `find "$HOME/Library/Application Support/org.ekadanta.app/meetings" -mmin -2 -type f`.
2. `osascript -e 'tell application id "org.ekadanta.app" to quit'`, then wait until `pgrep -f "Ekadanta.app/Contents/MacOS"` is empty.
3. Move the old app aside (`$S/previous/Ekadanta-<commit>.app`), `ditto` the new one to `/Applications/Ekadanta.app`, run the codesign check on it.
4. Start with a log: `open --stderr $S/ekadanta.log /Applications/Ekadanta.app`. Running the binary directly makes macOS apply the terminal's permissions instead.

Shell notes: zsh doesn't split `$VAR`; `log` is a zsh builtin, use `/usr/bin/log`.

---

## 6. Architecture

Tauri 2 tray app. Rust in `src-tauri/src/`, plain HTML/CSS/JS in `ui/` with no build step (`frontendDist: ../ui`, `withGlobalTauri: true`, CSP `default-src 'self'; connect-src ipc: http://ipc.localhost`). `CLAUDE.md` describes each module; the essentials:

| File | Role |
|---|---|
| `main.rs` | Tray (menu: Open Ekadanta, Quit), on-demand window (900×640, min 720×460), shared `Status` (`Downloading(u8)`, `Ready`, `Failed`, `Error`), `App` trait, model install, startup. Every way of quitting ends in `RunEvent::Exit`, which saves the meeting and closes the model on the UI thread (nothing there may wait for the UI). `show_window` uses its own thread (Windows deadlock) |
| `settings.rs` | One JSON file. Fields and defaults: `language` English, `model` Tinyasr, `words` [], `shortcut` "control+shift+Space", `mode` Hold, `microphone` None (auto), `live_words` true, `offer_notes` true, `keep_dictations` false, `keep_last` Some(10), `previews` false. Changing language, model or words re-installs/reconfigures the model |
| `shortcut.rs` | Registers the shortcut and Esc while dictating; releases it while a new one is being recorded |
| `permissions.rs` | Microphone, Typing (Accessibility, renamed "Device Control and Data Access" in macOS 27), Computer (audio capture: no public API, uses a private function looked up at run time). Windows: microphone only. The window polls every 2 s |
| `calls.rs` | Every 2 s, which apps use mic and speakers; offers notes for Zoom, Teams, FaceTime, Slack, Webex, Discord, WhatsApp, Signal and others. Windows reads the registry (microphone only) |
| `history.rs` | Last dictations (`dictations.json`), only if Keep is on |
| `dictation.rs` | Thread turning shortcut events into record → transcribe → type; 70 ms tick feeds `Live` and the pill. If nothing takes text: clipboard + pill "Copied" |
| `tidy.rs` | Removes hesitations and false starts; `tidy_words`, `ends_sentence` |
| `typing.rs` | Types the text; live typing and cursor-following on Mac (section 7). Windows types at the end with `enigo` |
| `transcribe.rs` | Speech models (section 8), `Live`, `Steady`, `Splitter`, `Rereader`, `Setup`, the model thread (loads on first use, unloads after 5 idle minutes) |
| `model.rs` | Downloads (pinned URLs, SHA-256, sizes), install/unpack |
| `audio.rs` | Microphone (avoids Bluetooth for dictation unless chosen) and computer sound (output device opened as input); keeps the device's rate, converted to 16 kHz later. `Recording::is_stale` checks silence and rate changes |
| `meeting.rs` | One thread per meeting, polls both sources every 0.5 s, a `Splitter` per side; clips join across pauses ≤2 s, up to 25 s; drafts re-read every 8 s of new speech **only while the window is open**; JSON file rewritten as it goes |
| `people.rs` | Zoom participant names from screen-reader labels (Mac only); the active speaker's tile is last; the user's own tile is the one last while only the mic hears speech |
| `overlay.rs` | The pill window (`ui/overlay.*`); click-through while dictating except the dot (turns into a cross near the pointer); pointer-follow thread; kept hidden between uses on Mac |
| `words.txt` | 62 built-in technical words (RAM, JSON, git rebase, Postgres…) |

### Tauri commands (registered in `generate_handler!` in `main.rs`)
`status`, `retry_install`, `speech_models`, `built_in_words`, `dev_build`, `audio::microphones`, `settings::settings`, `settings::change_settings`, `shortcut::record_shortcut`, `shortcut::set_shortcut`, `history::dictations`, `history::delete_dictations`, `history::copy_text`, `permissions::permissions`, `permissions::allow`, `opens_at_login`, `open_at_login`, `calls::current_offer`, `calls::answer_offer`, `overlay::drag_pill`, `overlay::pill_edge`, `dictation::dismiss_pill`, `meeting::{start_meeting, edit_meeting, stop_meeting, current_meeting, unnamed_meeting, name_meeting, past_meetings, read_meeting, delete_meeting}`. A new command must be added there; a new Tauri JS API needs a permission in `src-tauri/capabilities/main.json` (today only `core:event:allow-listen`, windows `main` and `overlay`).

### Data on disk (`~/Library/Application Support/org.ekadanta.app/`)
`settings.json`, `dictations.json`, `pill` (pill position), `meetings/*.json` (lines `{at, who, text}` plus notes, title, times), `model/` (all model files, plus generated `words.txt`, `words.vocab`, `engine.config` for Parakeet).

### Mac bundle files
`Entitlements.plist`: `com.apple.security.device.audio-input` (without it the hardened runtime feeds zeros and may never ask). `Info.plist`: `LSUIElement` true, microphone and audio-capture usage strings. `tauri.conf.json`: `macOSPrivateApi` true, bundle targets `app` and `nsis`.

---

## 7. Live typing (macOS), the part the user cares most about

Behaviour: in toggle mode, words appear where the cursor is as you speak. The last words are corrected by deleting back to the first difference, **at most 60 characters (`REACH`), and never anything else**. When the user presses a key or clicks, what stands there is theirs: typing waits until they stop for 0.7 s (`HANDS_OFF`), then types only the words said after the last typed one, wherever the cursor is now. Words carry the time they were said; that is how it finds where to go on.

Details that took real browser testing to get right:
- Key events go out at **session level** (`SessionEventTap`). Earlier taps count as the user's own keys, and live typing would wait for the user after its own first word. User keys/clicks are counted through HID counters.
- Text goes out in chunks of 20 UTF-16 units with 15 ms pauses (`PAUSE`), with key-up events; Safari mixed up longer pieces.
- Accessibility reads: `AXFocusedUIElement`, `AXSelectedTextRange`, `AXStringForRange`, `AXRole`, `AXUIElementIsAttributeSettable(AXValue)`.
- **Chrome/Brave** expose Accessibility only after something asks the app element for its `AXRole` (~0.2 s). **Safari** takes ~0.5 s the first time. So for browsers, typing waits up to 3 s (`WAKING`) until the browser says where the cursor is. Browser list in `system::is_browser()` (Safari, Chrome, Brave, Edge, Arc, Vivaldi, Opera, Chromium).
- Not a text box (AXButton, AXLink, AXCheckBox, AXRadioButton, AXPopUpButton, AXMenuButton, or an AXWebArea whose value can't be set): browsers would treat keys as page shortcuts, so nothing is typed; words wait on the pill and go to the clipboard at the end ("Copied").
- The first word is capitalised only if the text before the cursor (or before a selection) ends a sentence or is empty. `before_cursor` returns `(text, something_selected)`; corrections never happen while something is selected.
- In toggle mode it stops when the second press is **released**, so the shortcut keys are up before typing.
- Hold mode and Windows don't type live (held keys would turn text into commands; Windows can't yet tell the user's keys from ours). They show the bubble and type at the end.

Constants in `typing.rs`: `HANDS_OFF` 700 ms, `WAIT` 3 s, `PATIENCE` 500 ms, `WAKING` 3 s, `REACH` 60. Tests use a fake desk (`mod fake`, `Desk{before, after, touches, app, held, tells, nowhere, selected, most}`).

---

## 8. Speech models

### TinyASR (default)
Pure Rust, Apache-2.0. Models pinned at Hugging Face `TelegramMessenger/TinyASR` revision `0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239`, downloaded gzipped and checked:
- `voice.onnx` (Silero VAD, 2.1 MB, always), `english.tzf` (36 MB), for Hinglish also `hindi.tzf` (41 MB) and `language.bin` (4.2 MB, language ID).
- Live mode revises its latest words ~3×/s; `Steady` types a word once 2 readings agree on it, and corrects a typed word once 4 agree (`TYPE_AFTER`, `CORRECT_AFTER`).
- Favoured words: `set_context_phrases`, strength `FAVOUR` 2.0, **silently ignores everything after the 64th** (user's words first, then `words.txt`). Strength 0 silently means the default 1.5. Twice the strength made ordinary speech worse.
- Clips get 0.3 s of silence on each side, or some that begin mid-word come back empty.

### Parakeet (optional)
NVIDIA Parakeet TDT 110M, int8, CC BY 4.0, via sherpa-onnx's conversion:
- URL `https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2`, SHA-256 `f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b`, 108,035,095 bytes. Unpacks to `encoder.int8.onnx`, `decoder.int8.onnx`, `joiner.int8.onnx`, `tokens.txt`.
- `OfflineRecognizer`, `nemo_transducer`, `modified_beam_search`, hotwords file + BPE vocab (`words.vocab`), `PARAKEET_FAVOUR` 2.0. Only words spelled in plain ASCII can be favoured. `engine.config` turns off ONNX's memory arena and thread spinning.
- Reads finished clips only, so `Rereader` re-reads the speech since the last pause every 0.3 s, commits at a 0.8 s pause (or keeps the last 2 s past 12 s) and emits the same `Commit`/`Partial` events as TinyASR.
- Hindi is always TinyASR's Hindi model.

### Hinglish routing
Each stretch between pauses goes to the model for its language; a dictation re-reads the latest stretch if the language turns out to be the other one. The check leans towards English (`LEAN` 3.0), because Indian English often sounds like Hindi to it (model confidence sent 28% of real Indian English to Hindi; the language model gets 7%). `TELLING` 1 s, `LOOK_BACK` 10 s.

### Meetings
Finished clips on the one model thread, both sides share it. `MEETING_PAUSE` 2 s, `MEETING_CLIP` 25 s, `MEETING_DRAFT` 8 s, `MAX_CLIP_SECONDS` 15, `THREADS` 2, unload after 5 minutes idle.

---

## 9. Measurements worth knowing

| What | Result |
|---|---|
| Real Indian English recordings, words wrong | Parakeet 15.5%, TinyASR 19–20%. In a separate run, Whisper Apex 19% against Parakeet 14.5% |
| Technical words right (462 generated clips) | 71% → 85% with the list (old stack); TinyASR 88% |
| Live words, first steady word | TinyASR 0.51 s, Parakeet 1.11 s; finish 0.19 s vs 0.23 s |
| Live typing on two 45 s real clips with 3 clicks | TinyASR retyped 11% / 48% of characters, Parakeet 23% / 28%; both left clicks intact |
| Hinglish, TinyASR Hindi model (362 public clips, forgiving spelling) | phone calls 16.5%, spontaneous 21.1%, tutorials 20.5%, casual 10.7% (Whisper large: 11.8/21.6/18.4/11.0) |
| Download size | 35 MB for English (TinyASR), +36 MB for Hinglish, +108 MB for Parakeet; the old stack downloaded 682 MB |
| App bundle | ~26 MB |

Tried without gain: wider beam search, volume normalising, the other English pack (25% wrong), gentler retyping rules (left text wrong until the end), favouring words harder. Filler "like" (~1 in 100 words in the user's meetings) needs a model that understands meaning, so it waits for the optional AI step.

---

## 10. Tests and CI

### Unit and speech tests (40, all passing)
By module: `audio` 4, `calls` 4, `history` 1, `meeting` 5, `overlay` 4, `people` 1, `permissions` 1, `settings` 1, `shortcut` 1, `tidy` 1, `transcribe` 9, `typing` 8. Speech tests download the models into `src-tauri/target/test-model` once (both TinyASR and Parakeet), then speak sentences with the system voice (`say` on Mac, SAPI on Windows) and check the transcripts; both models are looped in `shows_words_while_speaking` and `favours_technical_words`. Never generate samples with several `say` processes at once (some voices come out damaged).

### `.github/workflows/ci.yml`
On every push and PR, matrix `macos-latest` (bundle `app`) and `windows-latest` (bundle `nsis`): checkout, `Swatinem/rust-cache@v2` (workspace `src-tauri`), a step that deletes `target/sherpa-onnx-prebuilt` and cleans `sherpa-onnx-sys` (the cache empties that download folder but keeps it, which the crate takes as "done"), `cargo clippy --all-targets -- -D warnings`, `cargo test -- --nocapture`, `npx -y @tauri-apps/cli@2 build --bundles <bundle>`. Read step results with `gh api repos/hegdev13/Ekadanta/actions/runs/<id>/jobs`.

### Browser typing check (temporary, on GitHub's Macs)
Checks live typing in real Chrome, Safari and TextEdit, in plain inputs, textareas, a Lexical editor (like WhatsApp Web) and ProseMirror (like ChatGPT), and on a page with no text box. How it was run: a detached worktree of the current commit, plus the `typing-check/` folder (a small Rust driver using the app's `typing.rs`, `page.html`, `check.py`) and a `typing.yml` workflow (runner `macos-26`, matrix of targets, screenshot artifact), committed to a branch named `typing-check`, pushed, read, then **the branch is deleted** from GitHub and locally. A copy lives in `$S/live/typing-check-copy/` (may be gone after a reboot). Last run (on the `2b44248` code): every check passed after fixing the test's own capitalisation expectations.

### Live-typing simulator
`$S/smooth/typ` (a local Rust tool) plays real recordings through the transcriber and the typing logic with simulated clicks, and reports lag, retyped share and what surrounds each click; `box.py` summarises. Set `PARAKEET=1` for Parakeet. Also a convenience copy.

### UI preview without the backend
Copy `ui/` to `$S/uiprev/`, add a `shim.js` (a stand-in for `window.__TAURI__` wrapped in an IIFE, so its names don't clash with `main.js`) before `main.js`, serve with `python3 -m http.server 8130`, open it in the built-in browser pane at 900×640, in light and dark. Stop the server afterwards.

---

## 11. UI (`ui/`)

- `index.html`, `main.js`, `style.css`: the main window. Sidebar: Home, Meetings, Words, Models, Settings, then a "Previews" group (AI, Connectors) shown when `settings.previews` or `dev_build()`. Sidebar footer shows status and download progress. A control names its setting in `data-setting` (radio cards for the model). Accent colour `#be461e`; CSS variables for light and dark.
- Home: how to dictate, tiles for model/language/words (`data-go` jumps to pages), missing-permission notices, recent dictations.
- Meetings: Take notes, list, open/copy/delete, live transcript and notes while recording.
- Words: add/remove chips, notice when past 64 words (TinyASR ignores the rest), built-in list in a `<details>`.
- Models: TinyASR and Parakeet cards with size or "Downloaded", language select.
- Settings: shortcut (record a new one), mode, microphone, write while you speak, offer notes, open at login, show previews, permissions list with Allow buttons.
- AI mock: provider cards (on this computer via Ollama or LM Studio / Claude / OpenAI, with the user's own key), an MCP toggle, disabled API key, toggles, sample summary with action items, ask box. Connectors mock: Apple Reminders, Things, Todoist, Notion, Linear, Google Tasks, Slack, Calendar, and example rules. **All inert.**
- `overlay.html/js/css`: the pill. `offer.html/js/css`: the "take notes?" pop-up (340×132).

---

## 12. Easy to get wrong (beyond `CLAUDE.md`)

- macOS sends silence, not an error, when mic or computer-audio permission is missing; Windows sends nothing while the computer is quiet.
- Bluetooth mics send silence for a second or more after opening and can change sample rate; 16 kHz speech labelled 44.1/48 kHz is never recognised.
- Creating a window inside an event handler can deadlock on Windows.
- After an ad-hoc rebuild the old permissions stop working even though Settings shows them on.
- Workflow YAML: check it parses before pushing (`ruby -ryaml -e 'YAML.load_file(...)'`); a stray `]]` broke it twice.
- When a check fails only on Windows, read the actual output before guessing.
- Chrome in CI: launch the binary directly (the Gatekeeper dialog blocks `open`). The typing driver needs AppKit linked for `NSWorkspace`.

---

## 13. History (short)

| Date | What |
|---|---|
| 25 Dec 2026 | Plan approved; Tauri tray app, sherpa-onnx, MIT, pushed public to GitHub |
| 26–27 Dec | Dictation, pill (movable, snaps), toggle mode, permissions list; Parakeet for English; meetings with speaker names from Zoom; call detection; shortcut change; keep-n dictations; certificate "Ekadanta Dev" set up |
| 27–28 Dec | Hinglish: Whisper Small Hinglish, then Whisper "Apex" large on Mac; accuracy runs on GitHub; technical-word list; published |
| 29–30 Dec | TinyASR evaluated (became Apache-2.0 on 29 Dec) |
| 31 Dec | TinyASR as main model (`0aec4a5`…`733e1be`); live typing rebuilt to follow the cursor (`fb6a3b0`); model choice, Words page, new window, previews (`caccd43`); selection and browser-wake fixes (`2b44248`); installed |
| 1 Jan 2027 | This handoff; `main` fast-forwarded to `tinyasr` |

---

## 14. Agent environment notes

- Runs in the Claude desktop app (Code tab) on the user's Mac, auto mode. Pushing to `main` without the user's explicit word was refused by the auto-mode classifier; ask first.
- Useful tools: the built-in browser pane (UI previews, screenshots), computer-use for checks in native apps (only with the user idle), `gh` for CI.
- Memory notes for this project: `~/.claude/projects/<this repo's path with / turned into ->/memory/` (`MEMORY.md` index plus `short-stepwise-updates`, `v1-scope-decisions`, `hinglish-mode`, `meetings-decisions`, `testing-on-this-mac`, `dictation-typing-and-words`, `tinyasr-trial`). They hold the measurements and the reasons behind decisions; update them rather than duplicating.
- Close each working turn with the app's wrap-up step, then a short plain closing message.
