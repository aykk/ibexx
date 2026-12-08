// the one place the site's links and figures come from. change a release here.
const repo = "https://github.com/aykk/ibexx";
const version = "0.9.3";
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

// a real climb, run on 6 Dec 2026 with Opus 5.5: a numpy model for Fashion-MNIST, eight tries.
// the score is accuracy on images the agent may measure against (0.8573 to 0.9030); the hidden
// test is the official test set, never in the folder (0.8468 to 0.8990). 7 tries kept, 1 thrown
// away. the record is bench/results/demo-fm/climb-take2-record.jsonl.
export const climb = {
  command:
    'ibexx climb "Raise the dev accuracy of the Fashion-MNIST model in train.py." --score "python score.py" --holdout "python holdout.py" --protect score.py --protect data',
  how: "A real run: Opus 5.5, eight tries, 14 minutes, about $0.48. 6 Dec 2026.",
};
