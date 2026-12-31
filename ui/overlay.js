const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);
const [pill, meter, close, bubble, words] = ["pill", "meter", "close", "bubble", "text"].map($);
const bars = [...meter.querySelectorAll("i")];
const levels = bars.map(() => 0);
const labels = { idle: "Ekadanta", starting: "Wait", listening: "Listening", transcribing: "Transcribing", nospeech: "No speech heard", copied: "No text box, so the text was copied" };
const notices = { nospeech: "No speech", copied: "Copied" };
bars.forEach((bar, i) => (bar.style.animationDelay = `${i * 70}ms`));

const setEdge = (edge) => (document.body.dataset.edge = edge);
invoke("pill_edge").then(setEdge);

window.__TAURI__.event.listen("pill", ({ payload: { state, level, text, edge, offset } }) => {
  setEdge(edge);
  document.body.style.setProperty("--offset", `${offset}px`);
  pill.className = state;
  meter.ariaLabel = labels[state];
  close.ariaLabel = close.title = state === "idle" ? "Hide the pill" : "Cancel, and type nothing";
  // The newest level enters at the end (right or bottom) and moves along.
  if (state === "listening") levels.push(level), levels.shift();
  else levels.fill(0);
  bars.forEach((bar, i) => bar.style.setProperty("--level", 0.16 + 0.84 * levels[i]));
  bubble.hidden = state === "idle" || !text;
  if (notices[state]) $("notice").textContent = notices[state];
  if (words.textContent !== text) words.textContent = text;
});

// The dot turns into a cross while the pointer is near it.
window.__TAURI__.event.listen("near", ({ payload }) => (close.className = payload ? "near" : ""));
close.onclick = () => invoke("dismiss_pill");

// Only the meter drags, so the cross stays clickable.
const drag = (dropped) => invoke("drag_pill", { dropped }).then(setEdge);
let moving = false; // one move in flight at a time, so the pill never lags behind
meter.onpointerdown = (event) => pill.className === "idle" && meter.setPointerCapture(event.pointerId);
meter.onpointermove = async (event) => {
  if (!meter.hasPointerCapture(event.pointerId) || moving) return;
  moving = true;
  await drag(false).finally(() => (moving = false));
};
meter.onlostpointercapture = () => drag(true);
