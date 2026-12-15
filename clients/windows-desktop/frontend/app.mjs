import { controls } from "./state.mjs";

const el = (id) => document.getElementById(id);
const invoke = window.__TAURI__?.core?.invoke;
let snapshot = { phase: "idle", message: "Start a simulated session.", replies: [], busy: false };
let pending = false;
let polling = false;
let connected = typeof invoke === "function";
let shown = "";

function render() {
  const c = controls(snapshot.phase, el("ack").checked, snapshot.busy, pending, connected);
  el("phase").textContent = snapshot.phase;
  el("message").textContent = snapshot.message;
  el("start").disabled = !c.start;
  el("stop").disabled = !c.stop;
  el("request").disabled = !c.submit;
  el("send").disabled = !c.submit || !el("request").value.trim();
  el("ack").disabled = !c.acknowledge;
  const next = JSON.stringify(snapshot.replies);
  if (shown !== next) {
    shown = next;
    const lines = snapshot.replies.length ? snapshot.replies : ["Responses appear here."];
    el("responses").replaceChildren(...lines.map((line) => {
      const p = document.createElement("p");
      p.textContent = line;
      return p;
    }));
  }
}

async function poll() {
  if (!connected || polling || pending) return;
  polling = true;
  try {
    snapshot = await invoke("poll_preview");
  } catch {
    connected = false;
    snapshot = { phase: "faulted", message: "Desktop connection lost. Close the preview window.", replies: [], busy: false };
    // Stop independently of future polling; no real capture exists in this app.
    try { await invoke("stop_preview"); } catch { /* peer already gone */ }
  } finally {
    polling = false;
    render();
  }
}

async function action(name, payload, nextPhase) {
  if (pending || !connected) return;
  pending = true;
  el("error").textContent = "";
  render();
  try {
    // Wait for an earlier poll to settle so it cannot overwrite this action.
    while (polling) await new Promise((resolve) => setTimeout(resolve, 10));
    await invoke(name, payload);
    if (nextPhase) snapshot = { ...snapshot, phase: nextPhase };
    if (name === "submit_preview") {
      snapshot = { ...snapshot, busy: true };
      el("request").value = "";
    }
  } catch (error) {
    el("error").textContent = typeof error === "string" ? error : "Preview command failed.";
  } finally {
    pending = false;
    render();
    await poll();
  }
}

el("ack").addEventListener("change", render);
el("request").addEventListener("input", render);
el("start").addEventListener("click", () => action("start_preview", { acknowledged: el("ack").checked }, "starting"));
el("stop").addEventListener("click", () => action("stop_preview", {}, "stopping"));
el("request-form").addEventListener("submit", (event) => {
  event.preventDefault();
  const text = el("request").value.trim();
  if (text && !el("send").disabled) action("submit_preview", { text });
});
if (!connected) snapshot.message = "Open the bundled Tauri desktop app to interact with the simulated worker.";
render();
if (connected) {
  poll();
  setInterval(poll, 150);
}
