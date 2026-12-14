<p align="center">
  <img src="assets/header.png" alt="Ibexx">
</p>

<p align="center">
  <strong>A coding agent harness built for long sessions and hill-climbing.</strong>
</p>

<p align="center">
  Language: <strong>English</strong> | <a href="README.zh-CN.md">简体中文</a> | <a href="README.ko.md">한국어</a>
</p>

<p align="center">
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-58A6FF?style=flat&colorA=222222" alt="License"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/Tauri-24C8DB?style=flat&colorA=222222&logo=tauri&logoColor=white" alt="Tauri"></a>
  <a href="https://x.com/4aykk"><img src="https://img.shields.io/badge/follow-%404aykk-000000?style=flat&logo=x&logoColor=white" alt="Follow @4aykk on X"></a>
</p>

<p align="center">
  <a href="https://www.ibexx.dev">ibexx.dev</a> · built by <a href="https://x.com/4aykk">@4aykk</a>
</p>

<p align="center">
  <img src="assets/app.png" alt="The Ibexx app: a session on the left, and Basecamp on the right with the plan, each step ticked, and the session's time, tokens and cost">
</p>

- A coding agent harness, like Claude Code or Pi: it works in your project folder with the model you pick. The desktop app and the command line share the same sessions.
  - Desktop app for [Windows](https://github.com/aykk/ibexx/releases/download/v0.9.6/Ibexx-0.9.6-windows-x64-setup.exe) or [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.6/Ibexx-0.9.6-macos.dmg)
  - `curl -fsSL https://www.ibexx.dev/install.sh | sh` for the command line on Mac and Linux
  - `irm https://www.ibexx.dev/install.ps1 | iex` in PowerShell for the command line on Windows
  - `ibexx update` installs a newer release; it says once a day when one is out, unless `"update_check": false` is in your settings
- Basecamp, the panel beside the chat, checks the agent's plan against what actually ran, and shows the assumptions it made on its own (keep, reject or correct each), changes it didn't mention (a package added, a function left unfinished, a test weakened), the files it changed, and the session's tokens, cache hits, cost and time.
  - `ibexx log --plan` prints the plan in the terminal
- Steer it mid-task: your message reaches the agent before its next step.
  - `ibexx chat`, then type while it works
- Revert to any save point, without touching your git history.
  - `ibexx undo` puts back what the last run changed
  - `ibexx undo --all` goes back to where the conversation began
  - `ibexx restore <id>` goes to any save point
  - `ibexx fork <id> <dir>` writes a save point out as a new folder
- You decide what runs without asking: file edits, network, shell commands.
  - `--allow read,write` reads and edits without asking, and still asks before commands and the network
  - with commands allowed, a command that names a path outside the project folder still asks first; a run with nobody to ask is not stopped
  - a command that holds more than three quarters of the machine's memory is ended; `"command_memory_gb"` in `settings.json` sets the limit and 0 lifts it
- Keeps a long session going: past 500,000 tokens it drops the output of old tool calls, and your messages and its replies stay word for word.
  - `--shorten-at 60000` moves the mark and `--shorten-at 0` never shortens; in the app, Settings has a box for it
  - a summary is written only when nothing is left to drop
- Flags a weakened test: at the end of a run it says if an assertion was removed, a skip mark was added or a test was deleted, and if "tests pass" was said with no test run since the last change.
- Climbs to a goal: it only keeps code that beats your benchmark (accuracy, speed, tests passed), checked on tests the agent never sees.
  - `ibexx climb "raise the accuracy of train.py" --score "python score.py dev" --holdout "python score.py heldout"`
  - `--score` prints the number to beat, `--holdout` scores on data the agent never sees
  - `--hide data/heldout` keeps a folder out of the agent's sight and the scorer's, in an OS sandbox; on Windows run `ibexx sandbox setup` once first. `--protect score.py` stops it editing the scorer
  - `--sandbox` runs the held-out command and an `--agent` command in the sandbox too
  - `--judge` in place of `--score`, for a goal with no number: a fresh reviewer compares each attempt with the best so far, asked twice with the two swapped, and it is kept only when both answers name it; on 30 bug fixes with a small model and 3 attempts it fixed no more than one run did (50 of 60 against 51) and cost six times as much ([test J](benchmarks/README.md))
  - one conversation runs through a climb: after each attempt the agent is told what was kept or thrown away and goes on from there, and the climb ends when it sees nothing left to try; `--fresh` starts every attempt from nothing
  - the agent can read its earlier attempts whole, and `--no-attempts` leaves that out; on 9 small tasks it read them in most attempts and ended no higher ([test A](benchmarks/README.md))
  - in the app, Climb is a mode under the message box: a note typed while it climbs reaches the try that is running and every try after it
  - a climb started in a chat is a turn of that chat: its tries start from the conversation (fresh while a file is hidden), and what came of it is told to the conversation; with Score left blank the reviewer decides
- Keeps working until your checks pass and a fresh reviewer agrees it is done.
  - `ibexx run "<task>" --until "cargo test" --review`
  - `--until auto` uses the project's own tests; a round that breaks a passing check is undone
- Maps your code as a graph: every file is a point, joined to the files it imports and ranked by how much of the rest leans on it. The agent reads it to find where things are defined and used.
  - the app draws it as ground, the most used files highest; `ibexx topo` prints it
  - pick a file on it to see what uses it and what it uses, by name; trace the links from one file to another; see how far a change reaches
  - `--topo`, or `"topo": true` in your settings, puts the map at the top of the agent's prompt; the helpers it sends to look things up have it unless you set `"topo": false`
  - `"topo_files": 5000` in your settings keeps the 5,000 best ranked files of a large project, and the map says how many were cut
  - `--topo-tools` adds four look-up tools: what a change reaches, unused code, several look-ups in one call
  - measured: with the map a small model found the same files for 15% less (128 runs) and a large model for no less (56 runs); a small model fixed 35 of 60 bugs with it and 36 without ([tests F, F2 and M2](benchmarks/README.md))

<p align="center">
  <img src="assets/codemap.png" alt="The code map of Ibexx's own code with src/climb.rs picked: beside the map, the seven files that use it and the nine it uses, each with the names that join them">
</p>

- A `.ibexxignore` file at the top of your project keeps files away from the agent: its file tools cannot read, list, search or change them, and they stay out of the code map.
  - written like a `.gitignore`, `!` lines included; the file tools cannot change it
  - a shell command can still reach those files; `--hide` in a climb covers the shell too
- Checks each edit with your language server and tells the agent what it broke, in that file and in the files that use it.
  - uses the one on your PATH: rust-analyzer, basedpyright, pyright, ruff, the TypeScript server, vtsls, gopls or clangd
  - a server that runs your project's code, like rust-analyzer, asks once per project; `--no-diagnostics` turns it off
  - not shown to help yet: on 30 Python bug fixes a small model fixed 33 of 60 with the checks and 35 of 60 without, inside the noise ([test L](benchmarks/README.md))
  - `--lookup`, or `"lookup": true` in your settings, lets the agent ask the server where a name is defined, where it is used and what it is; off unless asked for: offered to a small model in 60 bug-fix runs, it was never called ([test L2](benchmarks/README.md))
- Runs on Claude, your ChatGPT plan, or any OpenAI-style endpoint, local models included.
  - `ibexx chat` with `ANTHROPIC_API_KEY` set runs on Claude Opus 5.5; `--model` picks another
  - `ibexx login chatgpt`, then `ibexx chat --provider chatgpt --model <one it lists>`
  - `ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder` for a local model through Ollama
  - `--fallback claude-sonnet-5-5` answers when the main model is overloaded or rate limited; in the app, Settings has a list to pick it from
- Uses your Claude Code skills and slash commands, takes hooks in Claude Code's format, and runs MCP servers.
  - `ibexx skills` lists the skills it found
  - `--mcp name=command` starts an MCP server; `--mcp name=https://...` reaches one over HTTP
  - `--mcp-header 'name=Authorization: Bearer ${TOKEN}'` sends a token, read from that environment variable
- Benchmarks: on 30 real bug fixes run twice on Opus 5.5, Ibexx fixed 49 of 60 and Claude Code 52, too close to call; one fix cost $0.12 with Ibexx and $0.18 with Claude Code.
  - the tests, their scripts and every result, the ones Ibexx lost included: [benchmarks](benchmarks/README.md)
- Starts in **47 ms** on Windows · **28,300** lines of Rust · **26** dependencies · Windows · macOS · Linux

Docs: [ibexx.dev/docs](https://www.ibexx.dev/docs)
