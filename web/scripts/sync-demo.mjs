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
  // the site's own name and headline are set in the same face
  fs.copyFileSync(path.join(ui, "fonts", file), path.join(pub, "fonts", file));
}
fs.copyFileSync(path.join(ui, "map.svg"), path.join(pub, "map.svg"));

const session = fs.readFileSync(path.join(here, "..", "demo", "session.json"), "utf8");
// the engine, as far as a recording can stand in for it. what would start work says so instead.
const stub = `
const DEMO = ${session.replace(/</g, "\\u003c")};
localStorage.setItem("folder", "C:/Users/you/dev/ibexx");
localStorage.setItem("model", DEMO.model);
localStorage.removeItem("panel");
const recorded = "This is a recording of a real session. Nothing runs here: download Ibexx to work in a folder of your own.";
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
  answer: () => null,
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
`;
const after = `
frameBar("windows");
reopen(DEMO.session.name).then(() => {
  document.getElementById("transcript").scrollTop = 0;
  window.parent?.postMessage({ ibexxDemo: "ready" }, "*");
});
// what the page around the recording asks it to show
window.addEventListener("message", (event) => {
  const asked = event.data && event.data.ibexxShow;
  if (asked === "conversation") closeDiff();
  else if (typeof asked === "string") showDiff(asked);
});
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
