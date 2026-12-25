const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const [status, progress, retry] = ["status", "progress", "retry"].map((id) => document.getElementById(id));

function show({ kind, value }) {
  status.textContent = {
    downloading: `Downloading the speech model, one time only: ${value}%`,
    ready: "Ready. Everything runs on this computer.",
    failed: `Setup didn't finish: ${value}`,
    error: value,
  }[kind];
  status.className = kind === "failed" || kind === "error" ? "error" : "";
  progress.hidden = kind !== "downloading";
  progress.value = kind === "downloading" ? value : 0;
  retry.hidden = kind !== "failed";
}

retry.onclick = () => invoke("retry_install");
listen("status", (event) => show(event.payload)).then(() => invoke("status").then(show));
