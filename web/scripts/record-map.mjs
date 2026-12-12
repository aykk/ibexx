// records the code map of Ibexx's own code, for the map the website lets a visitor pick at:
// the graph the app draws, and what the engine says of each file on it. run by hand before a
// release, with the binary of that release:
//
//   node scripts/record-map.mjs ../target/release/ibexx
//
// the page built from it (scripts/sync-demo.mjs) answers the app's questions from this file
// alone, so what a visitor sees is what the engine said, not something made up for the site.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.join(here, "..", "..");
const binary = path.resolve(process.argv[2] || path.join(repo, "target", "release", "ibexx"));
const git = (...args) => execFileSync("git", ["-C", repo, ...args], { encoding: "utf8" }).trim();

// the map is made of a fresh copy of the last commit, in a folder of its own: only what is in
// git is in it, with git's history, and nothing a person keeps beside the code. the engine's
// own folder for the run is a scratch one too
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "ibexx-map-"));
const copy = path.join(scratch, "ibexx");
execFileSync("git", ["clone", "--quiet", "--local", "--no-hardlinks", repo, copy]);
execFileSync("git", ["-C", copy, "checkout", "--quiet", "--detach", git("rev-parse", "HEAD")]);
const env = { ...process.env, IBEXX_HOME: path.join(scratch, "home") };
const ask = (...args) => JSON.parse(execFileSync(binary, ["--workspace", copy, "topo", ...args], { encoding: "utf8", env, maxBuffer: 64 * 1024 * 1024 }));

const graph = ask("--graph");
const tracked = new Set(git("ls-tree", "-r", "--name-only", "HEAD").split("\n"));
const strays = graph.nodes.map((node) => node.path).filter((file) => !tracked.has(file));
if (strays.length) throw new Error(`the map holds files that are not in git, and is not recorded: ${strays.slice(0, 5).join(", ")}`);

// as much of each list as the page shows, and no more: the file is sent to every visitor
const ROWS = 12;
const short = (link) => ({ path: link.path, names: link.names.slice(0, 3), kind: link.kind });
const facts = {};
for (const node of graph.nodes) {
  const said = ask("--file", node.path, "--facts");
  facts[node.path] = {
    lang: said.lang,
    place: said.place,
    files: said.files,
    defines: said.defines.slice(0, ROWS * 2).map((def) => ({ name: def.name, kind: def.kind, line: def.line })),
    defines_count: said.defines_count,
    uses: said.uses.slice(0, ROWS).map(short),
    used_by: said.used_by.slice(0, ROWS).map(short),
    uses_count: said.uses_count,
    used_by_count: said.used_by_count,
    reach: said.reach,
    changes_with: said.changes_with.filter((other) => tracked.has(other.path)).slice(0, 8),
  };
}
// a recording says nothing of the day it was made on: no file "changed today"
for (const node of graph.nodes) node.recent = false;

const out = path.join(here, "..", "demo", "map.json");
fs.writeFileSync(out, JSON.stringify({ commit: git("rev-parse", "--short", "HEAD"), files: graph.files, graph, facts }));
fs.rmSync(scratch, { recursive: true, force: true });
console.log(`map: ${graph.nodes.length} files and ${graph.edges.length} links at ${git("rev-parse", "--short", "HEAD")}, ${(fs.statSync(out).size / 1024).toFixed(0)} KB`);
