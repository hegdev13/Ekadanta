const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);

invoke("current_offer").then((offer) => {
  if (!offer) return;
  const start = offer.kind === "start";
  $("question").textContent = start ? `On a call in ${offer.app}?` : `Your call in ${offer.app} seems to be over`;
  $("detail").textContent = start
    ? "Ekadanta can write it down. Let the others know if you do."
    : "Ekadanta is still taking notes.";
  $("yes").textContent = start ? "Take notes" : "Stop and save";
  $("no").textContent = start ? "Not now" : "Keep going";
});
$("yes").onclick = () => invoke("answer_offer", { yes: true });
$("no").onclick = () => invoke("answer_offer", { yes: false });
