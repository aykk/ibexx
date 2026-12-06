// the one place the site's links and figures come from. change a release here.
const repo = "https://github.com/aykk/ibexx";
const version = "0.9.1";

export const release = {
  version,
  repo,
  x: "https://x.com/4aykk",
  notes: `${repo}/releases/tag/v${version}`,
  windowsInstaller: `${repo}/releases/download/v${version}/Ibexx-${version}-windows-x64-setup.exe`,
  windowsCli: `${repo}/releases/download/v${version}/ibexx-${version}-windows-x64.exe`,
  // builds the command line from source on Windows, macOS and Linux. checked on Windows.
  cargo: `cargo install --git ${repo} ibexx`,
  installerSize: "3.9 MB",
  cliSize: "7.0 MB",
};

// every figure here was measured, on the date and in the way its note says
export const measured = [
  {
    what: "Tokens sent with a one-line message",
    figure: "2,573",
    beside: "Claude Code 2.1 sends 18,277 and Pi 1.8 sends 2,346 for the same message on the same model.",
    how: "Three runs each, Haiku 5.5, each tool's own count. 6 Dec 2026.",
  },
  {
    what: "Bug fixes solved, of 40",
    figure: "35",
    beside: "Claude Code 35, Pi 37. Ibexx used 50k tokens a task, Pi 54k, Claude Code 228k.",
    how: "20 SWE-bench Verified tasks, twice each, Haiku 5.5, an earlier build. 5 Dec 2026.",
  },
  {
    what: "A save point of 20,000 files",
    figure: "0.08 s",
    beside: "Taken before every step that changes a file, so any step can be undone.",
    how: "Median of five with nothing changed. The first save points of a new folder read every file and take far longer. Windows 11, one PC. 6 Dec 2026.",
  },
  {
    what: "The command line",
    figure: "7.0 MB",
    beside: "One file. The desktop app's installer is 3.9 MB.",
    how: "Release 0.9.1 for Windows.",
  },
];
