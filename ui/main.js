const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const isMac = navigator.platform.startsWith("Mac");

function element(tag, text = "", className = "") {
  const node = document.createElement(tag);
  node.textContent = text;
  node.className = className;
  return node;
}

// Pages

const tabs = [...document.querySelectorAll("nav button[data-page]")];
let current = "home";
function go(page) {
  current = page;
  tabs.forEach((tab) => {
    const current = tab.dataset.page === page;
    if (current) tab.setAttribute("aria-current", "page");
    else tab.removeAttribute("aria-current");
    $(tab.dataset.page).hidden = !current;
  });
  if (page !== "settings") stopRecording();
}
tabs.forEach((tab) => (tab.onclick = () => go(tab.dataset.page)));
document.querySelectorAll("[data-go]").forEach((button) => (button.onclick = () => go(button.dataset.go)));

// Setup and dictation status

const modelNames = { tinyasr: "TinyASR", parakeet: "Parakeet" };
let status = { kind: "ready" };

function showStatus(next) {
  status = next;
  const { kind, value } = next;
  const model = modelNames[settings?.model] ?? "";
  $("state").textContent = {
    downloading: `Downloading ${model}: ${value}%`,
    ready: `Ready · ${model}`,
    failed: "Setup didn't finish",
    error: `Ready · ${model}`,
  }[kind];
  $("state").className = { downloading: "busy", failed: "error" }[kind] ?? "";
  $("status").textContent = {
    downloading: Object.values(installed).some(Boolean)
      ? "Downloading the speech model, one time only. Until it's done, dictation uses the model you had."
      : "Downloading the speech model, one time only.",
    failed: `Setup didn't finish: ${value}`,
    error: value,
  }[kind] ?? "";
  $("status").hidden = kind === "ready";
  $("status").className = kind === "failed" || kind === "error" ? "banner error" : "banner";
  $("progress").hidden = kind !== "downloading";
  $("progress").value = kind === "downloading" ? value : 0;
  $("retry").hidden = kind !== "failed";
}

const showError = (error) => showStatus({ kind: "error", value: error });

$("retry").onclick = () => invoke("retry_install");
listen("status", (event) => showStatus(event.payload)).then(() => invoke("status").then(showStatus));

// Settings: each control names the setting it changes

let settings;
const controls = [...document.querySelectorAll("[data-setting]")];

let dev = false; // a developer build shows the previews whatever the setting

function showSettings() {
  for (const control of controls) {
    const value = settings[control.dataset.setting];
    if (control.type === "checkbox") control.checked = value;
    else if (control.type === "radio") control.checked = control.value === value;
    else control.value = value ?? "";
  }
  $("keys").replaceChildren(...keyCaps(settings.shortcut));
  const hold = settings.mode === "hold";
  $("how").replaceChildren(
    hold ? "Hold " : "Press ",
    ...keyCaps(settings.shortcut),
    hold ? " in any app, speak, and let go." : " in any app, speak, and press it again.",
    " Esc cancels.",
  );
  $("where").textContent = isMac && !hold && settings.liveWords
    ? "Your words appear where the cursor is while you speak. Click or fix a word at any time, then keep talking."
    : "Your words are typed where the cursor is when you finish.";
  $("tile-model").textContent = modelNames[settings.model];
  $("tile-language").textContent = settings.language === "hinglish" ? "Hinglish" : "English";
  $("tile-words").textContent = settings.words.length ? `${settings.words.length} of your own` : "Add your own";
  const previews = settings.previews || dev;
  document.querySelectorAll("[data-preview]").forEach((node) => (node.hidden = !previews));
  if (!previews && ["ai", "connectors"].includes(current)) go("settings");
  showStatus(status);
  showWords();
  showDictations();
}

async function save() {
  await invoke("change_settings", { settings }).catch(showError);
  showSettings();
  showModels();
}

for (const control of controls) {
  control.onchange = async () => {
    const name = control.dataset.setting;
    let value = control.type === "checkbox" ? control.checked : control.value || null;
    if (name === "keepLast" && value) value = Number(value);
    settings[name] = value;
    await save();
  };
}

// Models: which are on this computer already

const sizes = { tinyasr: "71 MB", parakeet: "108 MB" };
let installed = {};
async function showModels() {
  installed = await invoke("speech_models").catch(() => ({}));
  document.querySelectorAll("[data-size]").forEach((node) => {
    const model = node.dataset.size;
    node.textContent = installed[model] ? "Downloaded" : `${sizes[model]} download`;
  });
}

// Words the models should favour

let builtIn = [];
const MOST = 64; // TinyASR uses no more than this

function showWords() {
  const own = settings.words;
  $("own-words").replaceChildren(...own.map((word) => {
    const [item, remove] = [element("li", word), element("button", "×")];
    remove.ariaLabel = remove.title = `Remove ${word}`;
    remove.onclick = () => {
      settings.words = settings.words.filter((w) => w !== word);
      save();
    };
    item.append(remove);
    return item;
  }));
  $("no-words").hidden = own.length > 0;
  const total = own.length + builtIn.filter((w) => !own.some((o) => o.toLowerCase() === w.toLowerCase())).length;
  $("words-limit").hidden = total <= MOST;
  $("words-limit").textContent = `TinyASR listens for the first ${MOST} words, yours first, so ${total - MOST} of the built-in ones are left out with it. Parakeet uses all of them.`;
  $("built-in").replaceChildren(...builtIn.map((word) => element("li", word)));
}

$("add-word").onsubmit = (event) => {
  event.preventDefault();
  const word = $("new-word").value.trim().replace(/\s+/g, " ");
  $("new-word").value = "";
  if (!word || settings.words.some((w) => w.toLowerCase() === word.toLowerCase())) return;
  settings.words = [...settings.words, word];
  save();
};

async function showMicrophones() {
  const all = await invoke("microphones");
  const chosen = settings.microphone;
  const options = [["", "Automatic"], ...all];
  if (chosen && !all.some(([id]) => id === chosen)) options.push([chosen, "Your choice (not connected)"]);
  $("microphone").replaceChildren(...options.map(([id, name]) => new Option(name, id)));
  $("microphone").value = chosen ?? "";
}

$("login").onchange = () => invoke("open_at_login", { open: $("login").checked }).catch((error) => {
  $("login").checked = !$("login").checked;
  showError(error);
});

// Recording a new shortcut

const names = isMac
  ? { control: "Control", alt: "Option", shift: "Shift", super: "Command" }
  : { control: "Ctrl", alt: "Alt", shift: "Shift", super: "Win" };
const keyName = (key) => names[key] ?? key.replace(/^(Key|Digit)/, "").replace(/([a-z])([A-Z])/g, "$1 $2");
const keyCaps = (shortcut) => shortcut.split("+").map((key) => element("kbd", keyName(key)));

let recording = false;

async function startRecording() {
  recording = true;
  $("record").textContent = "Cancel";
  $("record-error").hidden = true;
  $("keys").textContent = "Press the new shortcut";
  await invoke("record_shortcut", { recording: true }).catch(showError);
}

async function stopRecording() {
  if (!recording) return;
  recording = false;
  $("record").textContent = "Change";
  $("keys").replaceChildren(...keyCaps(settings.shortcut));
  await invoke("record_shortcut", { recording: false }).catch(showError);
}

$("record").onclick = () => (recording ? stopRecording() : startRecording());
window.addEventListener("blur", stopRecording);
window.addEventListener("keydown", async (event) => {
  if (!recording || event.repeat) return;
  event.preventDefault();
  if (event.code === "Escape") return stopRecording();
  const held = [["control", event.ctrlKey], ["alt", event.altKey], ["shift", event.shiftKey], ["super", event.metaKey]]
    .filter(([, down]) => down).map(([name]) => name);
  if (/^(Control|Alt|Shift|Meta|OS|Fn|CapsLock)/.test(event.code)) {
    $("keys").replaceChildren(...held.map((key) => element("kbd", keyName(key))));
    return;
  }
  const shortcut = [...held, event.code].join("+");
  try {
    await invoke("set_shortcut", { shortcut });
    settings.shortcut = shortcut;
    recording = false;
    $("record").textContent = "Change";
    $("record-error").hidden = true;
    showSettings();
  } catch (error) {
    $("keys").textContent = "Press the new shortcut";
    $("record-error").textContent = error;
    $("record-error").hidden = false;
  }
}, true);

// Recent dictations

const sameDay = (a, b) => a.toDateString() === b.toDateString();
const clock = (seconds) => new Date(seconds * 1000).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
function when(seconds) {
  const date = new Date(seconds * 1000);
  const time = clock(seconds);
  return sameDay(date, new Date()) ? `Today, ${time}` : `${date.toLocaleDateString([], { day: "numeric", month: "short" })}, ${time}`;
}

async function showDictations() {
  const all = await invoke("dictations");
  const { keepDictations } = settings;
  $("empty").hidden = keepDictations && all.length > 0;
  $("empty").textContent = keepDictations
    ? "Your next dictation will appear here."
    : "Turn on Keep to find your last dictations here. They're saved only on this computer.";
  $("forget").hidden = !all.length;
  $("dictations").replaceChildren(...all.map(({ at, text }) => {
    const [item, body, copy] = [element("li"), element("div"), element("button", "Copy")];
    body.append(element("p", text, "text"), element("time", when(at)));
    copy.onclick = async () => {
      await invoke("copy_text", { text }).then(() => (copy.textContent = "Copied"), showError);
      setTimeout(() => (copy.textContent = "Copy"), 1200);
    };
    item.append(body, copy);
    return item;
  }));
}

$("forget").onclick = () => invoke("delete_dictations").catch(showError).then(showDictations);

// Permissions, checked again and again because they change outside the app

const uses = {
  microphone: ["Microphone", "To hear you."],
  typing: ["Typing for you", isMac ? "Called Device Control and Data Access, or Accessibility before macOS 27. Also used to see who is speaking in Zoom." : ""],
  computer: ["Computer sound", "To write down the other side of a call. Not needed for dictation."],
};
const answers = { allowed: "Allowed", denied: "Not allowed", unasked: "Not asked yet", unknown: "Can't tell" };
let known = "";

function permissionRow([permission, access]) {
  const [name, why] = uses[permission];
  const [row, label] = [element("div", "", "row line"), element("span", name)];
  let hint = why;
  if (permission === "typing" && access === "denied") {
    hint += " If Ekadanta is already switched on there, remove it with the minus button and add it again.";
  }
  label.append(element("small", hint));
  row.append(label, element("span", answers[access], `access ${access}`));
  if (access !== "allowed") {
    const button = element("button", access === "unasked" ? "Allow" : "Open settings");
    button.onclick = () => invoke("allow", { permission }).catch(showError).then(showPermissions);
    row.append(button);
  }
  return row;
}

async function showPermissions() {
  const all = await invoke("permissions");
  if (JSON.stringify(all) === known) return;
  known = JSON.stringify(all);
  $("permissions").replaceChildren(...all.map(permissionRow));
  const needed = all.filter(([permission, access]) => permission !== "computer" && (access === "denied" || access === "unasked"));
  $("missing").replaceChildren(...needed.map(permissionRow));
}
setInterval(() => document.hidden || showPermissions(), 2000);

// Meetings

let startedAt = null; // when the current meeting started, or null

const pad = (n) => String(n).padStart(2, "0");
function time(seconds) {
  const [h, m, s] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, Math.floor(seconds) % 60];
  return h ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

function showLines(box, lines) {
  box.replaceChildren(...lines.map(({ at, who, text }) => {
    const line = element("p");
    line.append(element("time", time(at)), element("b", who), element("span", text));
    return line;
  }));
}

async function showMeeting(meeting) {
  const opening = meeting && startedAt === null;
  // Never overwrite these while the user may be typing in them.
  if (opening || !meeting) $("notes").value = meeting?.notes ?? "";
  startedAt = meeting ? Date.now() - meeting.elapsed * 1000 : null;
  $("start").hidden = $("hint").hidden = $("past").hidden = !!meeting;
  if (meeting) $("no-meetings").hidden = true;
  $("stop").hidden = $("clock").hidden = $("live").hidden = $("recording").hidden = !meeting;
  $("start").disabled = $("stop").disabled = false;
  $("stop").textContent = "Stop";
  $("warning").hidden = !meeting?.warning;
  $("warning").textContent = meeting?.warning ?? "";
  tick();

  const box = $("transcript");
  const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 20;
  showLines(box, meeting?.lines ?? []);
  if (meeting && !meeting.lines.length) box.textContent = "Listening. Words appear after each pause.";
  if (atEnd) box.scrollTop = box.scrollHeight;

  if (opening) {
    closeReader();
    go("meetings");
  }
  if (!meeting) {
    showPast();
    const file = await invoke("unnamed_meeting");
    if (startedAt === null) showNaming(file);
  } else {
    showNaming(null);
  }
}

const tick = () => startedAt !== null && ($("clock").textContent = time((Date.now() - startedAt) / 1000));
setInterval(tick, 1000);

let unnamed = null; // the file waiting for a name

function showNaming(file) {
  if (file === unnamed) return;
  unnamed = file;
  $("naming").hidden = !file;
  $("title").value = "";
  if (file) {
    closeReader();
    go("meetings");
    $("title").focus();
  }
}

async function name(title) {
  const file = unnamed;
  await invoke("name_meeting", { file, title }).then(() => {
    showNaming(null);
    openReader(file);
  }, showError);
  showPast();
}
$("naming").onsubmit = (event) => {
  event.preventDefault();
  name($("title").value);
};
$("skip").onclick = () => name("");

async function showPast() {
  const past = await invoke("past_meetings");
  $("no-meetings").hidden = past.length > 0 || startedAt !== null;
  $("past").replaceChildren(...past.map((meeting) => {
    const [item, body, open] = [element("li"), element("div"), element("button", "Open")];
    body.append(element("p", meeting.title ?? "Meeting"), element("time", span(meeting)));
    open.onclick = () => openReader(meeting.file);
    item.append(body, open);
    return item;
  }));
}

// Reading a past meeting

const span = ({ started, ended }) => `${when(started)} to ${clock(ended)}`;

async function openReader(file) {
  const meeting = await invoke("read_meeting", { file }).catch(showError);
  if (!meeting) return;
  const title = meeting.title ?? "Meeting";
  $("name").textContent = title;
  $("date").textContent = span(meeting);
  $("own-notes").textContent = meeting.notes;
  $("own-notes").hidden = !meeting.notes;
  showLines($("lines"), meeting.lines);
  if (!meeting.lines.length) $("lines").textContent = "Nothing was said.";
  $("copy").textContent = "Copy";
  $("copy").onclick = async () => {
    const lines = meeting.lines.map(({ at, who, text }) => `${who} (${time(at)}): ${text}`);
    const text = [title, span(meeting), meeting.notes, ...lines].filter(Boolean).join("\n\n");
    await invoke("copy_text", { text }).then(() => ($("copy").textContent = "Copied"), showError);
    setTimeout(() => ($("copy").textContent = "Copy"), 1200);
  };
  $("delete").textContent = "Delete";
  $("delete").onclick = async () => {
    if ($("delete").textContent === "Delete") {
      $("delete").textContent = "Delete for good?";
      setTimeout(() => ($("delete").textContent = "Delete"), 4000);
      return;
    }
    await invoke("delete_meeting", { file }).then(() => {
      if (file === unnamed) showNaming(null);
      closeReader();
    }, showError);
    showPast();
  };
  $("overview").hidden = true;
  $("reader").hidden = false;
  $("back").focus();
}

function closeReader() {
  $("overview").hidden = false;
  $("reader").hidden = true;
}
$("back").onclick = closeReader;

$("start").onclick = () => {
  $("start").disabled = true;
  invoke("start_meeting").then(showMeeting, (error) => {
    $("start").disabled = false;
    showError(error);
  });
};
$("stop").onclick = () => {
  $("stop").disabled = true;
  $("stop").textContent = "Saving…";
  invoke("stop_meeting").catch(showError);
};
$("notes").oninput = () => startedAt !== null && invoke("edit_meeting", { notes: $("notes").value });

// Start

async function refresh() {
  showPermissions();
  showMicrophones(); // devices come and go
  showModels();
  $("login").checked = await invoke("opens_at_login").catch(() => false);
}

go("home");
Promise.all([invoke("settings"), invoke("built_in_words"), invoke("dev_build")]).then(([saved, words, isDev]) => {
  [settings, builtIn, dev] = [saved, words, isDev];
  showSettings();
  refresh();
  window.addEventListener("focus", refresh);
  listen("dictations", showDictations);
  listen("meeting", (event) => showMeeting(event.payload)).then(() => invoke("current_meeting").then(showMeeting));
});
