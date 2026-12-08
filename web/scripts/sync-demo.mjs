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

for (const file of ["app.js", "style.css", "map.svg", "icons-license.txt"]) fs.copyFileSync(path.join(ui, file), path.join(demo, file));
for (const file of fs.readdirSync(path.join(ui, "fonts"))) {
  fs.copyFileSync(path.join(ui, "fonts", file), path.join(demo, "fonts", file));
  // the site's own name is set in the same face
  fs.copyFileSync(path.join(ui, "fonts", file), path.join(pub, "fonts", file));
}
fs.copyFileSync(path.join(ui, "map.svg"), path.join(pub, "map.svg"));

// the recording is played through the page's own functions. if one is renamed, say so here
// instead of showing a page that does nothing.
const script = fs.readFileSync(path.join(ui, "app.js"), "utf8");
for (const name of ["function onEvent(", "function onAsk(", "function closeAsk(", "function onFinished(", "function open(", "function resetConversation(", "function showDiff(", "function closeDiff(", "function reopen(", "function frameBar(", "async function send(", "async function steer(", "function leaveHome("]) {
  if (!script.includes(name)) throw new Error(`the app's page no longer has \`${name}\`, which the recording is played through`);
}

const session = fs.readFileSync(path.join(here, "..", "demo", "session.json"), "utf8");
// the engine, as far as a recording can stand in for it. what would start work says so instead.
const stub = `
const DEMO = ${session.replace(/</g, "\\u003c")};
localStorage.setItem("folder", DEMO.folder);
localStorage.setItem("model", DEMO.model);
localStorage.removeItem("panel");
const recorded = "This is a recording of a real session. Nothing runs here: download Ibexx to work in a folder of your own.";
// the question on screen, waiting for the visitor's answer
let answered = null;
// the one restore the recording holds was done for real after the session: back to the first
// save point. pressed here, it shows what the app said and held then.
let restored = false;
// while the session is being played the folder is asked nothing: in the app the list of changed
// files is asked of the folder when a turn ends
let playing = false;
const handlers = {};
const answers = {
  has_key: () => true,
  opening: () => null,
  rules: () => DEMO.rules,
  sessions: () => [{ ...DEMO.session, current: true, ago: "recorded" }],
  open_session: () => DEMO.opened,
  // answered a moment later, as a folder is: a show that has begun by then decides the answer
  changed_files: async () => {
    await new Promise((done) => setTimeout(done, 0));
    return playing ? [] : restored ? DEMO.restored.files : DEMO.files;
  },
  file_diff: (asked) => DEMO.diffs[asked.path] || Promise.reject("That file is not part of the recording."),
  new_conversation: () => null,
  stop: () => null,
  note: () => null,
  answer: (said) => { if (answered) answered(said); return null; },
  save_key: () => null,
  restore: (asked) => {
    const real = DEMO.restored;
    if (!real || asked.id !== real.id) return Promise.reject("The recording holds one restore: back to the first save point.");
    if (!restored && real.kept && handlers["ibexx-event"]) handlers["ibexx-event"]({ payload: { type: "snapshot", id: real.kept.id, label: "kept", ts_ms: Date.now() } });
    restored = true;
    return real.said;
  },
};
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
// the recording is of a session under way: past the home screen the app starts on
leaveHome();
const pause = (ms) => new Promise((done) => setTimeout(done, ms));
let run = 0;
const records = DEMO.opened.records;
const calls = {};
for (const record of records) if (record.type === "model_response") for (const call of record.tool_calls) calls[call.id] = call;
// what the person did in the recorded session: how the first question was answered, and the
// note sent while the agent worked
const person = DEMO.person || {};
const firstYes = { allow: true, always: Boolean(person.asks && person.asks[0] && /for this session/.test(person.asks[0].pressed)) };
const noted = person.noted || null;
// the note was typed while the step before this entry of the log was still running
const noteAt = noted ? records.findIndex((record) => (record.ts_ms || 0) >= noted.at) : -1;
// the reply that started that step: the place to begin from, to see the note go in
let noteFrom = 0;
for (let index = 0; index < noteAt; index++) if (records[index].type === "model_response") noteFrom = index;
const box = document.getElementById("message");
// the page around the app is told which part is on show, so that its buttons follow the app:
// the session plays into the note, and from there the buttons would still say "Watch it climb"
const tell = (show) => window.parent?.postMessage({ ibexxDemo: "showing", show }, "*");
// counts every show the visitor asks for. what plays on by itself stops when it changes.
let asked = 0;
// where the work stood after each entry, as the engine's tracker had it then. a step's clock is
// stopped at what it showed at that entry: the recording is not played at the speed it happened.
const statusAfter = new Map((DEMO.statuses || []).map((one) => [one.after, one.status]));
function stood(index, at) {
  const status = statusAfter.get(index);
  if (!status) return;
  onStatus({ ...status, steps: status.steps.map((step) => ({ ...step, ms: step.ms + (step.since ? Math.max(0, at - step.since) : 0), since: null })) });
}

// leave what was showing: a turn in the middle of being played is ended, a question taken off
function leave() {
  run += 1;
  playing = false;
  if (answered) answered(null);
  closeAsk();
  box.value = "";
  restored = false;
  if (turn) onFinished({ text: null, stop: "done", error: null, next: null });
}

// the session as it stands when it is opened again: all of it at once
async function whole() {
  leave();
  await reopen(DEMO.session.name);
  // as the window stood when the session ended: the folder had been asked what changed
  await refreshFiles();
}

// the note, typed into the message box and sent with the page's own Enter: while the agent
// works, a line is a note for its next step
async function typeNote(mine, slow) {
  box.value = "";
  if (slow) {
    for (const letter of noted.text) {
      if (mine !== run) return;
      box.value += letter;
      await pause(16);
    }
    await pause(450);
  } else box.value = noted.text;
  if (mine !== run) return;
  await send();
  if (slow) await pause(1100);
}

// the session as it happened, a step at a time. hold: it runs to the first question at once,
// and that question waits for the visitor's own answer. from: the entries before this one are
// drawn at once, with every question answered as it was then.
async function play(hold, from = 0) {
  leave();
  const mine = run;
  playing = true;
  resetConversation();
  let ranOn = DEMO.model;
  let began = 0;
  let last = 0;
  let slow = !hold && from === 0;
  let forSession = from > 0;
  for (const [index, record] of records.entries()) {
    if (mine !== run) return;
    if (from > 0 && index === from) slow = true;
    last = record.ts_ms || last;
    if (record.type === "model") { ranOn = record.name; continue; }
    if (record.type === "session_end") continue;
    if (record.type === "session_start") {
      open(record.task, [], 0, record.ts_ms || 0, ranOn);
      began = record.ts_ms || 0;
      if (slow) await pause(700);
      continue;
    }
    if (index === noteAt && noted) {
      if (slow) tell("steer");
      await typeNote(mine, slow);
      if (mine !== run) return;
    }
    if (record.type === "gate_decision" && record.decision === "approved" && !forSession) {
      const call = calls[record.call_id];
      onAsk({ id: record.seq, tool: record.tool, effect: record.effect, detail: (call && call.args && call.args.command) || "", forever: null, session: "commands" });
      // left alone, the question is answered the way it was answered then
      const said = await new Promise((done) => { answered = done; if (slow) setTimeout(() => done(firstYes), 1900); });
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
      if (forSession) document.getElementById("g-irreversible").textContent = "Allowed";
      slow = true;
    }
    onEvent(record);
    stood(index, record.ts_ms || last);
    if (slow) await pause(record.type === "model_response" ? 420 : record.type === "tool_result" ? 170 : 30);
  }
  if (mine !== run || !turn) return;
  // how long the turn took then, not how long it took to play now
  turn.started = Date.now() - Math.max(0, last - began);
  // the turn is over: the plan as the last entry left it, and the folder can be asked what changed
  stood(records.length - 1, last);
  playing = false;
  onFinished({ text: null, stop: "done", error: null, next: null });
  // played to its end and left alone: on to what changed, then to the way back
  const then = asked;
  await pause(4500);
  if (then !== asked) return;
  tell("changes");
  await shows.changes();
  await pause(7000);
  if (then !== asked) return;
  tell("undo");
  await shows.undo();
  // and from the start again: the session plays on a loop
  await pause(8000);
  if (then !== asked) return;
  tell("watch");
  play(false);
}

const shows = {
  watch: () => play(false),
  steer: () => play(false, noteFrom),
  // the file the work was on, not what a run of it left beside it
  changes: async () => { await whole(); showDiff(DEMO.files.find((file) => !file.includes("__pycache__")) || DEMO.files[0]); },
  undo: async () => {
    await whole();
    closeDiff();
    // the first save point, chosen, and Restore pressed once: the second press is the visitor's
    const first = document.querySelector("#p-saves li");
    if (first && !first.classList.contains("chosen")) first.click();
    document.getElementById("restore").click();
    const panel = document.getElementById("panel");
    panel.scrollTop = panel.scrollHeight;
  },
};
window.addEventListener("message", (event) => {
  const show = event.data && event.data.ibexxShow;
  if (!shows[show]) return;
  asked += 1;
  shows[show]();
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
  JSON.stringify({ task: data.task, model: data.model, tools: data.tools, requests: data.requests, tokens: data.tokens, shown: data.shown, files: data.files, scores: data.scores || null, tries: data.tries || null }, null, 2),
);

console.log(`demo: the app's page with a recording of ${data.tools} tool calls`);
