const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

// Setup and dictation status

function showStatus({ kind, value }) {
  $("status").textContent = {
    downloading: `Downloading the speech model, one time only: ${value}%`,
    ready: "",
    failed: `Setup didn't finish: ${value}`,
    error: value,
  }[kind];
  $("status").hidden = kind === "ready";
  $("status").className = kind === "failed" || kind === "error" ? "error" : "";
  $("progress").hidden = kind !== "downloading";
  $("progress").value = kind === "downloading" ? value : 0;
  $("retry").hidden = kind !== "failed";
}

const showError = (error) => showStatus({ kind: "error", value: error });

$("retry").onclick = () => invoke("retry_install");
listen("status", (event) => showStatus(event.payload)).then(() => invoke("status").then(showStatus));

// Hold or toggle

const modes = [...document.getElementsByName("mode")];
const showMode = () => invoke("dictation_mode").then((mode) => modes.forEach((m) => (m.checked = m.value === mode)));
modes.forEach((m) => (m.onchange = () => invoke("set_dictation_mode", { mode: m.value }).catch(showError)));
showMode();

// Microphone

async function showMicrophones() {
  const { chosen, all } = await invoke("microphones");
  const options = [["", "Automatic"], ...all];
  if (chosen && !all.some(([id]) => id === chosen)) options.push([chosen, "Your choice (not connected)"]);
  $("microphone").replaceChildren(...options.map(([id, name]) => new Option(name, id, false, id === (chosen ?? ""))));
}
$("microphone").onchange = () => invoke("set_microphone", { id: $("microphone").value }).catch(showError);
window.addEventListener("focus", showMicrophones); // devices come and go
showMicrophones();

// Meetings

let startedAt = null; // when the current meeting started, or null

const pad = (n) => String(n).padStart(2, "0");
function time(seconds) {
  const [h, m, s] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, Math.floor(seconds) % 60];
  return h ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

function showMeeting(meeting) {
  const opening = meeting && startedAt === null;
  if (opening || !meeting) {
    // Never overwrite these while the user may be typing in them.
    $("title").value = meeting?.title ?? "";
    $("notes").value = meeting?.notes ?? "";
  }
  startedAt = meeting ? Date.now() - meeting.elapsed * 1000 : null;
  $("start").hidden = $("hint").hidden = !!meeting;
  $("stop").hidden = $("clock").hidden = $("live").hidden = !meeting;
  $("start").disabled = $("stop").disabled = false;
  $("stop").textContent = "Stop";
  $("warning").hidden = !meeting?.warning;
  $("warning").textContent = meeting?.warning ?? "";
  tick();

  const box = $("transcript");
  const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 20;
  box.replaceChildren(...(meeting?.lines ?? []).map(({ at, speaker, text }) => {
    const [line, when, who] = ["p", "time", "b"].map((tag) => document.createElement(tag));
    when.textContent = time(at);
    who.textContent = speaker;
    line.append(when, who, text);
    return line;
  }));
  if (meeting && !meeting.lines.length) box.textContent = "Listening. Words appear after each pause.";
  if (atEnd) box.scrollTop = box.scrollHeight;
  if (opening || !meeting) showPast();
}

const tick = () => startedAt !== null && ($("clock").textContent = time((Date.now() - startedAt) / 1000));
setInterval(tick, 1000);

async function showPast() {
  const past = await invoke("past_meetings");
  $("past-section").hidden = startedAt !== null || !past.length;
  $("past").replaceChildren(...past.map(({ file, title }) => {
    const [item, button, date] = ["li", "button", "span"].map((tag) => document.createElement(tag));
    date.textContent = file.slice(0, 16).replace(".", ":");
    button.append(title, date);
    button.onclick = () => invoke("open_meeting", { file }).catch(showError);
    item.append(button);
    return item;
  }));
}

$("start").onclick = () => {
  $("start").disabled = true;
  invoke("start_meeting", { title: $("title").value }).then(showMeeting, (error) => {
    $("start").disabled = false;
    showError(error);
  });
};
$("stop").onclick = () => {
  $("stop").disabled = true;
  $("stop").textContent = "Saving…";
  invoke("stop_meeting").catch(showError);
};
$("title").oninput = $("notes").oninput = () => {
  if (startedAt !== null) invoke("edit_meeting", { title: $("title").value, notes: $("notes").value });
};
listen("meeting", (event) => showMeeting(event.payload)).then(() => invoke("current_meeting").then(showMeeting));
