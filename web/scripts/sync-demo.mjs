// puts the app's own page into the website, to replay a real session in: the same HTML, CSS and
// script the desktop app ships, with the engine stood in for by a recording of what it said.
// run before `next dev` and `next build`.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, "..", "..", "app", "ui");
const pub = path.join(here, "..", "public");
const demo = path.join(pub, "demo");
fs.rmSync(demo, { recursive: true, force: true });
fs.mkdirSync(path.join(demo, "fonts"), { recursive: true });
fs.mkdirSync(path.join(pub, "fonts"), { recursive: true });

for (const file of ["app.js", "style.css", "map.svg"]) fs.copyFileSync(path.join(ui, file), path.join(demo, file));
for (const file of fs.readdirSync(path.join(ui, "fonts"))) {
  fs.copyFileSync(path.join(ui, "fonts", file), path.join(demo, "fonts", file));
  // the site's own name is set in the same face
  fs.copyFileSync(path.join(ui, "fonts", file), path.join(pub, "fonts", file));
}
fs.copyFileSync(path.join(ui, "map.svg"), path.join(pub, "map.svg"));

// the recording is played through the page's own functions. if one is renamed, say so here
// instead of showing a page that does nothing.
const script = fs.readFileSync(path.join(ui, "app.js"), "utf8");
for (const name of ["function onEvent(", "function onAsk(", "function closeAsk(", "function onFinished(", "function open(", "function resetConversation(", "function showDiff(", "function closeDiff(", "function reopen(", "function frameBar("]) {
  if (!script.includes(name)) throw new Error(`the app's page no longer has \`${name}\`, which the recording is played through`);
}

const session = fs.readFileSync(path.join(here, "..", "demo", "session.json"), "utf8");
// the engine, as far as a recording can stand in for it. what would start work says so instead.
const stub = `
const DEMO = ${session.replace(/</g, "\\u003c")};
localStorage.setItem("folder", "C:/Users/you/dev/ibexx");
localStorage.setItem("model", DEMO.model);
localStorage.removeItem("panel");
const recorded = "This is a recording of a real session. Nothing runs here: download Ibexx to work in a folder of your own.";
// the question on screen, waiting for the visitor's answer
let answered = null;
const answers = {
  has_key: () => true,
  opening: () => null,
  rules: () => DEMO.rules,
  sessions: () => [{ ...DEMO.session, current: true, ago: "recorded" }],
  open_session: () => DEMO.opened,
  changed_files: () => DEMO.files,
  file_diff: (asked) => DEMO.diffs[asked.path] || Promise.reject("That file is not part of the recording."),
  new_conversation: () => null,
  stop: () => null,
  answer: (said) => { if (answered) answered(said); return null; },
  save_key: () => null,
};
const handlers = {};
window.__TAURI__ = {
  core: { invoke: async (command, asked) => (answers[command] ? answers[command](asked || {}) : Promise.reject(recorded)) },
  event: { listen: async (name, handler) => { handlers[name] = handler; return () => {}; } },
  dialog: { open: async () => null },
  // the window's own buttons are drawn as on Windows, and do nothing here
  window: { getCurrentWindow: () => ({ minimize() {}, toggleMaximize() {}, close() {}, isMaximized: async () => false, onResized: async () => () => {} }) },
};
// the page around the app must not jump when something inside it takes the keyboard
const focusOf = HTMLElement.prototype.focus;
HTMLElement.prototype.focus = function () { focusOf.call(this, { preventScroll: true }); };
`;
// playing the recording: the log's entries are handed to the page one after another, through
// the same functions the engine's events arrive at, so what is drawn is what the app draws
const after = `
(() => {
frameBar("windows");
const pause = (ms) => new Promise((done) => setTimeout(done, ms));
let run = 0;
const calls = {};
for (const record of DEMO.opened.records) if (record.type === "model_response") for (const call of record.tool_calls) calls[call.id] = call;

// leave what was showing: a turn in the middle of being played is ended, a question taken off
function leave() {
  run += 1;
  if (answered) answered(null);
  closeAsk();
  if (turn) onFinished({ text: null, stop: "done", error: null, next: null });
}

// the session as it stands when it is opened again: all of it at once
async function whole() {
  leave();
  await reopen(DEMO.session.name);
}

// the session as it happened, a step at a time. hold: it runs to the first question at once,
// and that question waits for the visitor's own answer.
async function play(hold) {
  leave();
  const mine = run;
  resetConversation();
  let ranOn = DEMO.model;
  let began = 0;
  let last = 0;
  let slow = !hold;
  let forSession = false;
  for (const record of DEMO.opened.records) {
    if (mine !== run) return;
    last = record.ts_ms || last;
    if (record.type === "model") { ranOn = record.name; continue; }
    if (record.type === "session_end") continue;
    if (record.type === "session_start") {
      open(record.task, [], 0, record.ts_ms || 0, ranOn);
      began = record.ts_ms || 0;
      if (slow) await pause(700);
      continue;
    }
    if (record.type === "gate_decision" && record.decision === "approved" && !forSession) {
      const call = calls[record.call_id];
      onAsk({ id: record.seq, tool: record.tool, effect: record.effect, detail: (call && call.args && call.args.command) || "", forever: null, session: "commands" });
      // in the recording the answer was yes. left alone, the question is answered the same way.
      const said = await new Promise((done) => { answered = done; if (slow) setTimeout(() => done({ allow: true }), 1900); });
      if (mine !== run) return;
      answered = null;
      closeAsk();
      if (!said || !said.allow) {
        // the recording holds only the run where the answer was yes
        onEvent({ ...record, decision: "denied" });
        onFinished({ text: null, stop: "done", error: null, next: null });
        document.getElementById("state").textContent = "Declined. The recording goes on only with a yes";
        return;
      }
      forSession = Boolean(said.always);
      slow = true;
    }
    onEvent(record);
    if (slow) await pause(record.type === "model_response" ? 420 : record.type === "tool_result" ? 170 : 30);
  }
  if (mine !== run || !turn) return;
  // how long the turn took then, not how long it took to play now
  turn.started = Date.now() - Math.max(0, last - began);
  onFinished({ text: null, stop: "done", error: null, next: null });
}

const shows = {
  watch: () => play(false),
  ask: () => play(true),
  changes: async () => { await whole(); showDiff(DEMO.files[0]); },
  undo: async () => {
    await whole();
    closeDiff();
    // the save point taken before the first change, chosen, and Restore pressed once: the
    // second press is the visitor's
    const first = document.querySelector("#p-saves li");
    if (first && !first.classList.contains("chosen")) first.click();
    document.getElementById("restore").click();
    const panel = document.getElementById("panel");
    panel.scrollTop = panel.scrollHeight;
  },
};
window.addEventListener("message", (event) => {
  const asked = event.data && event.data.ibexxShow;
  if (shows[asked]) shows[asked]();
});
whole().then(() => {
  document.getElementById("transcript").scrollTop = 0;
  window.parent?.postMessage({ ibexxDemo: "ready" }, "*");
});
})();
`;
let html = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const marker = '<script src="app.js"></script>';
if (!html.includes(marker)) throw new Error("the app's page no longer loads its script the way this expects");
html = html.replace(marker, `<script>${stub}</script>${marker}<script>${after}</script>`);
fs.writeFileSync(path.join(demo, "index.html"), html);

// figures the page shows beside the recording, taken from the recording itself
const data = JSON.parse(session);
fs.writeFileSync(
  path.join(here, "..", "demo", "figures.json"),
  JSON.stringify({ task: data.task, model: data.model, tools: data.tools, requests: data.requests, tokens: data.tokens, shown: data.shown, files: data.files }, null, 2),
);
console.log(`demo: the app's page with a recording of ${data.tools} tool calls`);
