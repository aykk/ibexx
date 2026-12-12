// the one place the site's links and figures come from. change a release here.
const repo = "https://github.com/aykk/ibexx";
const version = "0.9.4";
const files = `${repo}/releases/download/v${version}`;

export const release = {
  version,
  repo,
  api: "https://api.github.com/repos/aykk/ibexx",
  x: "https://x.com/4aykk",
  notes: `${repo}/releases/tag/v${version}`,
  windows: `${files}/Ibexx-${version}-windows-x64-setup.exe`,
  mac: `${files}/Ibexx-${version}-macos.dmg`,
  // one line installs the latest command line, checked against the release's checksums.
  // the scripts are in public/
  install: {
    unix: "curl -fsSL https://www.ibexx.dev/install.sh | sh",
    windows: "irm https://www.ibexx.dev/install.ps1 | iex",
  },
  // builds the command line from source on Windows, macOS and Linux. checked on Windows.
  cargo: `cargo install --git ${repo} ibexx`,
};

// what was measured, with how and when. each list is one row of cards: one measure a card,
// three tools. the test was written down before it ran (bench/rig/PREREG.md, test R) and every
// run is counted: bench/results/r.
// test R: 30 SWE-bench Verified tasks, twice each, Opus 5.5, the same prompt for each tool,
// tokens and cost read from the API's own figures. by the rule fixed beforehand: no difference
// found in fixes solved between any two tools; Claude Code costs more than Ibexx (1.68 times,
// interval 1.51 to 1.87) and than Pi; Ibexx and Pi do not differ in cost.
export const benchmarks = [
  {
    id: "solved",
    point: "Bug fixes solved, of 60",
    title: "30 real bug fixes, twice each",
    unit: "of 60",
    top: 60,
    rows: [
      { name: "Ibexx", value: 49 },
      { name: "Pi", value: 48 },
      { name: "Claude Code", value: 52 },
    ],
    how: "SWE-bench Verified on Opus 5.5, same prompt for each. With 30 tasks a gap of 3 or 4 is too close to call. 6 Dec 2026.",
  },
  {
    id: "tokens",
    point: "Tokens for one bug fix",
    title: "Mean over the same 60 runs",
    unit: "tokens",
    rows: [
      { name: "Ibexx", value: 81000 },
      { name: "Pi", value: 71000 },
      { name: "Claude Code", value: 227000 },
    ],
    how: "Counted at the API for all three. Most of them are cached, so read this with the cost.",
  },
  {
    id: "cost",
    point: "Cost of one bug fix",
    title: "Mean over the same 60 runs, list price",
    unit: "dollars",
    rows: [
      { name: "Ibexx", value: 0.118, show: "$0.12" },
      { name: "Pi", value: 0.112, show: "$0.11" },
      { name: "Claude Code", value: 0.177, show: "$0.18" },
    ],
    how: "API list price. One model, one kind of task.",
  },
];

// the code map, measured with it and without it. tests F, F2, F2s and M2 in the diary
// (benchmarks/rig/PREREG.md), 9 and 10 Dec 2026. finding: real commits of four private
// projects as tasks, the agent only reads and names the files to change; cost is a cold
// session's, with the map over without it. Haiku 5.5: 32 tasks, 128 runs, 0.846 (0.761 to
// 0.927), and the same setting run against itself came out at 0.96 to 0.98. Opus 5.5: 14
// tasks, 56 runs, 0.96, no difference by the rule. files found: no difference in either.
// fixing (M2): 30 SWE-bench Verified tasks twice, Haiku 5.5, 35 of 60 with the map, 36 without.
export const codemap = [
  {
    id: "find",
    point: "Cost to find the right files",
    title: "With the code map, against without it",
    unit: "times the cost without the map",
    top: 1,
    rows: [
      { name: "Haiku 5.5", value: 0.85, show: "0.85×", ours: true },
      { name: "Opus 5.5", value: 0.96, show: "0.96×", ours: true },
      { name: "No map", value: 1, show: "1×", ours: false },
    ],
    how: "Real commits in four private projects: the agent names the files to change. Haiku 5.5, 128 runs: 15% cheaper. Opus 5.5, 56 runs: too close to call. It found the same files either way. 9 Dec 2026, on the map of 0.9.4: links have come from imports since, and that has not been measured.",
  },
  {
    id: "fix",
    point: "Bugs fixed, of 60",
    title: "30 real bug fixes, twice each, Haiku 5.5",
    unit: "of 60",
    top: 60,
    rows: [
      { name: "With the map", value: 35, ours: true },
      { name: "Without", value: 36, ours: false },
    ],
    how: "SWE-bench Verified. No difference: the map saves a small model some searching, and does not make it fix more. 9 Dec 2026, on the map of 0.9.4.",
  },
];

// a real climb, run on 6 Dec 2026 with Opus 5.5: a numpy model for Fashion-MNIST, eight tries.
// the score is accuracy on images the agent may measure against (0.8573 to 0.9030); the hidden
// test is the official test set, never in the folder (0.8468 to 0.8990). 7 tries kept, 1 thrown
// away. the record is bench/results/demo-fm/climb-take2-record.jsonl.
export const climb = {
  command:
    'ibexx climb "Raise the dev accuracy of the Fashion-MNIST model in train.py." --score "python score.py" --holdout "python holdout.py" --protect score.py --protect data',
  how: "A real run: Opus 5.5, eight tries, 14 minutes, about $0.48. 6 Dec 2026.",
};
