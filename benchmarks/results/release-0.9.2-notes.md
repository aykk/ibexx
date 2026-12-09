Third test build ahead of 1.0, and the first with a Mac build. The Mac build is a bit buggier: if you use it on a Mac, please let me know how your experience went.

## What changed

- A Mac build: one app and one command line for both Intel and Apple silicon.
- The gate's rows in the side panel (Write, Network, Shell) are switches. Flip one while the agent works, and take back an "Allowed" you gave earlier. Each flip is written into the session's record as yours.
- A link in a reply can be clicked and opens in your browser.
- The folder button opens a menu: the folder in use, the folders you worked in before, "Open another folder" starting where you are, and the folder itself in Explorer or Finder.
- The model list is the app's own menu, as wide as its button.
- Save points on a large folder are faster. The one after a first save of 20,000 new files took 37.8 s and takes about 0.1 s.

## Fixed

- "Changed files" lists files a command made, and is right again after a restore.
- A session opened again shows how each turn ended, when each thing was said, and what it cost on the model it ran on.
- A paste takes text as text, and only PNG, JPEG, GIF and WebP as pictures.
- A very large file or a command that prints without end is no longer held in memory whole.
- A file held by another program is tried again before a save point gives up.
- A restore gives a file its permission bits back on Linux and macOS.
- The diff view says when only line endings changed.
- A helper agent stops at a climb's time limit.
- `--parallel` together with `--mcp` is refused instead of going wrong.

## Files

- `Ibexx-0.9.2-windows-x64-setup.exe` is the desktop app for Windows. It installs for your user, needs no admin rights, and replaces 0.9.1.
- `ibexx-0.9.2-windows-x64.exe` is the command line for Windows. Rename it to `ibexx.exe` and put it on your PATH.
- `Ibexx-0.9.2-macos.dmg` is the desktop app for the Mac.
- `ibexx-0.9.2-macos` is the command line for the Mac. Make it executable with `chmod +x` and put it on your PATH.
- `SHA256SUMS.txt` has the checksums.

The files are not code-signed. Windows SmartScreen warns the first time ("More info", then "Run anyway"). macOS warns the first time too: allow it under System Settings, Privacy & Security.

You need an Anthropic API key, Git for running commands on Windows, and Node.js for the Browser switch.

If something breaks, please open an issue.
