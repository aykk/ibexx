// turns the data of a real session, as the app's own window was handed it, into the recording
// the website replays. run once after a session was recorded:
//   node scripts/record.mjs <dump.json> <restore.json> <extra.json> <statuses.json>
// dump: the session before anything was restored. restore: what the app said and held after the
// first save point was restored for real. extra: figures measured outside the app (the scores).
// statuses: where the work stood after each entry of the log, by the engine's own tracker.
// names of the person's own folders and their search path are taken out. nothing else is changed.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const [dump, restore, extra, statuses] = process.argv.slice(2);
if (!dump) throw new Error("give the file the session was dumped to");

const FOLDER = "fashion-mnist";
// the folder the session ran in, however it is written, becomes a plain one
const clean = (file) => {
  const text = fs
    .readFileSync(file, "utf8")
    .replace(/^\uFEFF/, "")
    .replace(new RegExp(String.raw`(?:\\\\\\\\\?\\\\)?C:(?:\\\\|\/)+Users(?:\\\\|\/)+[^\\\/"]+(?:\\\\|\/)+AppData(?:\\\\|\/)+Local(?:\\\\|\/)+Temp(?:\\\\|\/)+[^"]*?demo-run(?:\\\\|\/)+${FOLDER}`, "g"), `C:\\\\Users\\\\you\\\\dev\\\\${FOLDER}`)
    .replace(new RegExp(String.raw`\/c\/Users\/[^\/"\\]+\/AppData\/Local\/Temp\/[^"\\ ]*?demo-run\/${FOLDER}`, "g"), `/c/Users/you/dev/${FOLDER}`)
    // the search path a shell printed names every program on the machine
    .replace(/no (\w+) in \(.*?\)(?=\\n|")/g, "no $1 in (the search path)")
    .replace(/\/c\/Users\/[^\/"\\]+/g, "/c/Users/you")
    .replace(/C:(\\\\|\/)Users(\\\\|\/)(?!you)[^\\\/"]+/g, "C:$1Users$2you");
  const leaked = text.match(/scratchpad|AppData|sk-ant|@gmail|jungm/gi);
  if (leaked) {
    const at = text.search(/scratchpad|AppData|sk-ant|@gmail|jungm/i);
    throw new Error(`still in ${path.basename(file)}: ${[...new Set(leaked)].join(", ")}, as in: ${text.slice(Math.max(0, at - 80), at + 80)}`);
  }
  return JSON.parse(text);
};

const data = clean(dump);
const records = data.opened.records;
const usage = records.filter((r) => r.type === "model_response").map((r) => r.usage || {});
const sum = (key) => usage.reduce((total, u) => total + (u[key] || 0), 0);
const more = extra ? JSON.parse(fs.readFileSync(extra, "utf8")) : {};
const out = {
  task: records.find((r) => r.type === "session_start").task,
  model: data.model,
  folder: `C:/Users/you/dev/${FOLDER}`,
  // what the window itself showed when the session ended
  shown: data.shown || null,
  requests: usage.length,
  tools: records.filter((r) => r.type === "tool_result").length,
  tokens: { input: sum("input_tokens"), output: sum("output_tokens"), cached: sum("cache_read_tokens") },
  since: data.since,
  files: data.files,
  diffs: data.diffs,
  session: data.sessions[0],
  opened: data.opened,
  rules: data.rules,
  // what the person did: the answer to the first question, and the note sent mid-work
  person: data.person ? { asks: data.person.asks, noted: data.person.noted } : null,
  // the restore done for real after the session, back to its first save point
  restored: restore ? clean(restore) : null,
  // the plan in the side panel as it stood after each entry of the log. entries past the dump
  // (the restore wrote one more) are left out.
  statuses: statuses ? clean(statuses).filter((one) => one.after < records.length) : [],
  // measured outside the app: the scores at the start and at the end, and the tries
  scores: more.scores || null,
  tries: more.tries || null,
};
const to = path.join(here, "..", "demo", "session.json");
fs.mkdirSync(path.dirname(to), { recursive: true });
fs.writeFileSync(to, JSON.stringify(out));
console.log(`recorded: ${records.length} log entries, ${out.tools} tool calls, ${out.requests} requests, ${(fs.statSync(to).size / 1024).toFixed(0)} KB`);
