// turns the data of a real session, as the app's own window was handed it, into the recording
// the website replays. run once after a session was recorded:
//   node scripts/record.mjs <dump.json>
// names of the person's own folders and their search path are taken out. nothing else is changed.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const [dump] = process.argv.slice(2);
if (!dump) throw new Error("give the file the session was dumped to");

let text = fs.readFileSync(dump, "utf8").replace(/^\uFEFF/, "");
// the folder the session ran in, however it is written, becomes a plain one
text = text
  .replace(/(?:\\\\\\\\\?\\\\)?C:(?:\\\\|\/)+Users(?:\\\\|\/)+[^\\\/"]+(?:\\\\|\/)+AppData(?:\\\\|\/)+Local(?:\\\\|\/)+Temp(?:\\\\|\/)+[^"]*?demo-run(?:\\\\|\/)+ibexx/g, "C:\\\\Users\\\\you\\\\dev\\\\ibexx")
  // the search path a shell printed names every program on the machine
  .replace(/no (\w+) in \(.*?\)(?=\\n|")/g, "no $1 in (the search path)")
  .replace(/\/c\/Users\/[^\/"\\]+/g, "/c/Users/you")
  .replace(/C:(\\\\|\/)Users(\\\\|\/)(?!you)[^\\\/"]+/g, "C:$1Users$2you");
const leaked = text.match(/scratchpad|AppData|sk-ant|@gmail/gi);
if (leaked) {
  const at = text.search(/scratchpad|AppData|sk-ant|@gmail/i);
  throw new Error(`still in the recording: ${[...new Set(leaked)].join(", ")}, as in: ${text.slice(Math.max(0, at - 80), at + 80)}`);
}

const data = JSON.parse(text);
const records = data.opened.records;
const usage = records.filter((r) => r.type === "model_response").map((r) => r.usage || {});
const sum = (key) => usage.reduce((total, u) => total + (u[key] || 0), 0);
const out = {
  task: records.find((r) => r.type === "session_start").task,
  model: data.model,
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
};
const to = path.join(here, "..", "demo", "session.json");
fs.mkdirSync(path.dirname(to), { recursive: true });
fs.writeFileSync(to, JSON.stringify(out));
console.log(`recorded: ${records.length} log entries, ${out.tools} tool calls, ${out.requests} requests, ${(fs.statSync(to).size / 1024).toFixed(0)} KB`);
