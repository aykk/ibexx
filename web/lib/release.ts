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
export const benchmarks = [
  {
    id: "message",
    title: "Tokens sent with a one-line message",
    lower: true,
    unit: "tokens",
    rows: [
      { name: "Ibexx", value: 2573 },
      { name: "Pi 1.8", value: 2346 },
      { name: "Claude Code 2.1", value: 18277 },
    ],
    how: "\"Reply with exactly the word pong.\" Three runs each, Haiku 5.5, each tool's own count. 6 Dec 2026.",
  },
  {
    id: "task",
    title: "Tokens used for a bug fix",
    lower: true,
    unit: "tokens",
    rows: [
      { name: "Ibexx", value: 50000 },
      { name: "Pi", value: 54000 },
      { name: "Claude Code", value: 228000 },
    ],
    how: "Mean over 40 runs: 20 SWE-bench Verified tasks, twice each, Haiku 5.5, an earlier build. 5 Dec 2026.",
  },
  {
    id: "solved",
    title: "Bug fixes solved, of 40",
    lower: false,
    unit: "of 40",
    rows: [
      { name: "Ibexx", value: 35 },
      { name: "Pi", value: 37 },
      { name: "Claude Code", value: 35 },
    ],
    how: "The same 40 runs. Each tool's two passes differed by one task, so a gap of two is not a clear difference.",
  },
];

// a real climb: the repo's own example, run on 6 Dec 2026 with Haiku 5.5. the score is how many
// of the cases the agent can see pass; the held-out check is on cases it never sees.
export const climb = {
  command: 'ibexx climb "Make slugify() pass more of the cases." --score "python3 score.py dev" --holdout "python3 score.py heldout" --hide cases/heldout.txt',
  start: { score: 1, holdout: 1 },
  attempts: [
    { n: 1, verdict: "kept", score: 4, holdout: 4 },
    { n: 2, verdict: "rejected", score: 4 },
    { n: 3, verdict: "rejected", score: 4 },
    { n: 4, verdict: "rejected", score: 4 },
    { n: 5, verdict: "no change" },
    { n: 6, verdict: "no change" },
  ] as { n: number; verdict: "kept" | "rejected" | "no change"; score?: number; holdout?: number }[],
  top: 4,
};
