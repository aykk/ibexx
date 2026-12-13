// the one place the site's links and figures come from. change a release here.
const repo = "https://github.com/aykk/ibexx";
const version = "0.9.6";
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

// what was measured, with how and when. each list is one row of cards: one measure a card.
// the test was written down before it ran (bench/rig/PREREG.md, test R); shown here are
// Ibexx and Claude Code.
// test R: 30 SWE-bench Verified tasks, twice each, Opus 5.5, the same prompt for each tool,
// tokens and cost read from the API's own figures. by the rule fixed beforehand: no difference
// found in fixes solved; Claude Code costs more than Ibexx (1.68 times, interval 1.51 to 1.87).
export const benchmarks = [
  {
    id: "solved",
    point: "Bug fixes solved, of 60",
    title: "30 real bug fixes, twice each",
    unit: "of 60",
    top: 60,
    rows: [
      { name: "Ibexx", value: 49 },
      { name: "Claude Code", value: 52 },
    ],
    how: "SWE-bench Verified on Opus 5.5 with the same prompt for both, run on 6 Dec 2026. With 30 tasks, a gap of 3 or 4 is too close to call.",
  },
  {
    id: "tokens",
    point: "Tokens for one bug fix",
    title: "Mean over the same 60 runs",
    unit: "tokens",
    rows: [
      { name: "Ibexx", value: 81000 },
      { name: "Claude Code", value: 227000 },
    ],
    how: "Tokens as the API counted them for both tools. Most are cached, so read this next to the cost.",
  },
  {
    id: "cost",
    point: "Cost of one bug fix",
    title: "Mean over the same 60 runs, list price",
    unit: "dollars",
    rows: [
      { name: "Ibexx", value: 0.118, show: "$0.12" },
      { name: "Claude Code", value: 0.177, show: "$0.18" },
    ],
    how: "At the API's list price, for one model and one kind of task.",
  },
];

// a real climb, run on 6 Dec 2026 with Opus 5.5: a numpy model for Fashion-MNIST, eight tries.
// the score is accuracy on images the agent may measure against (0.8573 to 0.9030); the hidden
// test is the official test set, never in the folder (0.8468 to 0.8990). 7 tries kept, 1 thrown
// away. the record is bench/results/demo-fm/climb-take2-record.jsonl.
export const climb = {
  command:
    'ibexx climb "Raise the dev accuracy of the Fashion-MNIST model in train.py." --score "python score.py" --holdout "python holdout.py" --protect score.py --protect data',
  how: "This command is from a real run on 6 Dec 2026: Opus 5.5, eight tries, 14 minutes, about $0.48.",
};
