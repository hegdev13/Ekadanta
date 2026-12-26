const pill = document.getElementById("pill");
const bars = [...pill.querySelectorAll("i")];
const levels = bars.map(() => 0);
const labels = { idle: "Ekadanta", starting: "Wait", listening: "Listening", transcribing: "Transcribing", nospeech: "No speech heard" };
bars.forEach((bar, i) => (bar.style.animationDelay = `${i * 70}ms`));

window.__TAURI__.event.listen("pill", ({ payload: { state, level } }) => {
  pill.className = state;
  pill.ariaLabel = labels[state];
  // The newest level enters at the end (right or bottom) and moves along.
  if (state === "listening") levels.push(level), levels.shift();
  else levels.fill(0);
  bars.forEach((bar, i) => bar.style.setProperty("--level", 0.16 + 0.84 * levels[i]));
});

const drag = (dropped) => window.__TAURI__.core.invoke("drag_pill", { dropped });
let moving = false; // one move in flight at a time, so the pill never lags behind
pill.onpointerdown = (event) => pill.setPointerCapture(event.pointerId);
pill.onpointermove = async (event) => {
  if (!pill.hasPointerCapture(event.pointerId) || moving) return;
  moving = true;
  await drag(false).finally(() => (moving = false));
};
pill.onlostpointercapture = () => drag(true);
