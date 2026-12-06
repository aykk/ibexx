// the one place the site's links and figures come from. change a release here.
const repo = "https://github.com/aykk/ibexx";
const version = "0.9.2";
const files = `${repo}/releases/download/v${version}`;

export const release = {
  version,
  repo,
  api: "https://api.github.com/repos/aykk/ibexx",
  x: "https://x.com/4aykk",
  notes: `${repo}/releases/tag/v${version}`,
  windows: `${files}/Ibexx-${version}-windows-x64-setup.exe`,
  mac: `${files}/Ibexx-${version}-macos.dmg`,
  windowsCli: `${files}/ibexx-${version}-windows-x64.exe`,
  macCli: `${files}/ibexx-${version}-macos`,
  // builds the command line from source on Windows, macOS and Linux. checked on Windows.
  cargo: `cargo install --git ${repo} ibexx`,
};

// what was measured, with how and when. each list is one row of cards: one measure a card,
// three tools. both tests were written down before they ran (bench/rig/PREREG.md, tests R and T)
// and every run is counted: bench/results/r and bench/results/t.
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
    how: "SWE-bench Verified on Opus 5.5, same prompt for each. A gap this size is inside run-to-run noise. 6 Dec 2026.",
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
    how: "Counted at the API, the same way for all three. Most of these are cheap cache reads: see the cost beside it.",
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
    how: "One model and one kind of task: other work may differ.",
  },
];

// test T: 12 small jobs, each with one change of mind sent while the tool was at work (4 that
// reverse an instruction, 4 that add a rule, 4 that drop one), twice each, Opus 5.5. followed:
// the finished work passes the checks for the new instruction. delay: seconds from the change
// being sent to the first request that carried it, median. no difference found by the rule.
export const steering = [
  {
    id: "followed",
    point: "Mid-task changes followed, of 24",
    title: "A change of mind sent while it works",
    unit: "of 24",
    top: 24,
    rows: [
      { name: "Ibexx", value: 24 },
      { name: "Pi", value: 24 },
      { name: "Claude Code", value: 24 },
    ],
    how: "12 jobs, twice each, on Opus 5.5. All three followed every change. 6 Dec 2026.",
  },
  {
    id: "delay",
    point: "Seconds until it acts on the change",
    title: "Median over the same 24 runs",
    unit: "seconds",
    rows: [
      { name: "Ibexx", value: 2.6, show: "2.6 s" },
      { name: "Pi", value: 2.3, show: "2.3 s" },
      { name: "Claude Code", value: 2.05, show: "2.1 s" },
    ],
    how: "Each tool passed the change on with its very next request. Short jobs: a change sent during a long command waits for it.",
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

export const climbCharts = [
  {
    id: "gain",
    point: "Accuracy gained",
    title: "Points, after 8 tries",
    unit: "points",
    rows: [
      { name: "Score", value: 4.6, show: "+4.6", ours: true },
      { name: "Hidden test", value: 5.2, show: "+5.2", ours: true },
    ],
    how: "Score: 85.7% to 90.3%. Hidden test: 84.7% to 89.9%.",
  },
  {
    id: "tries",
    point: "Tries kept, of 8",
    title: "Kept only if the score went up",
    unit: "tries",
    top: 8,
    rows: [
      { name: "Kept", value: 7, ours: true },
      { name: "Thrown away", value: 1 },
    ],
    how: "Fashion-MNIST, Opus 5.5.",
  },
];
