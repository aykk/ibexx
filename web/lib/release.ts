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

// what was measured, with how and when. each list is one chart: one measure, three tools.
// these two are from the earlier round on Haiku 5.5; the round on Opus 5.5 (test R) replaces them.
export const benchmarks = [
  {
    id: "task",
    point: "Tokens for one bug fix",
    title: "Mean over 40 runs",
    unit: "tokens",
    rows: [
      { name: "Ibexx", value: 50000 },
      { name: "Pi", value: 54000 },
      { name: "Claude Code", value: 228000 },
    ],
    how: "20 SWE-bench Verified tasks, twice each, Haiku 5.5, an earlier build of Ibexx. One kind of task and one model: other work may differ. 5 Dec 2026.",
  },
  {
    id: "solved",
    point: "Bug fixes solved, of 40",
    title: "The same 40 runs",
    unit: "of 40",
    top: 40,
    rows: [
      { name: "Ibexx", value: 35 },
      { name: "Pi", value: 37 },
      { name: "Claude Code", value: 35 },
    ],
    how: "Each tool's two passes differed by one task, so a gap of two is not a clear difference.",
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
