<p align="center">
  <img src="assets/header.png" alt="Ibexx">
</p>

<p align="center">
  <strong>A coding agent harness built for hill-climbing.</strong>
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

- Only keeps code that beats your benchmark (accuracy, speed, tests passed), checked on tests the agent never sees.
  - `ibexx climb "raise the accuracy of train.py" --score "python score.py dev" --holdout "python score.py heldout"`
  - `--score` prints the number to beat, `--holdout` scores on data the agent never sees
  - `--hide data/heldout` keeps a folder out of the agent's sight, `--protect score.py` stops it editing the scorer
  - `--sandbox` runs the scorer and an `--agent` command in an OS sandbox; on Windows run `ibexx sandbox setup` once first
  - `--judge` in place of `--score`, for a goal with no number: a fresh reviewer compares each attempt with the best so far, asked twice with the two swapped, and it is kept only when both answers name it; not yet measured against one round of work
  - the agent can read its earlier attempts whole, and `--no-attempts` leaves that out; on 9 small tasks it read them in most attempts and ended no higher ([test A](benchmarks/README.md))
- Command line and desktop app, sharing the same sessions.
  - Desktop app for [Windows](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-windows-x64-setup.exe) or [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-macos.dmg)
  - `curl -fsSL https://www.ibexx.dev/install.sh | sh` for the command line on Mac and Linux
  - `irm https://www.ibexx.dev/install.ps1 | iex` in PowerShell for the command line on Windows
  - `ibexx update` installs a newer release; it says once a day when one is out, unless `"update_check": false` is in your settings
- Shows the agent's plan, checked against what actually ran.
  - `ibexx log --plan` prints it in the terminal
- Keeps working until your checks pass and a fresh reviewer agrees it is done.
  - `ibexx run "<task>" --until "cargo test" --review`
  - `--until auto` uses the project's own tests; a round that breaks a passing check is undone
- Maps your code: the files the rest of the code uses most sit at the top of the prompt, and whatever your message or a search names comes with where it is defined, which files use it and what changes with it.
  - `ibexx topo` prints the map; `--topo`, or `"topo": true` in your settings, gives it to the agent
  - `--topo-tools` adds four look-up tools: what a change reaches, unused code, several look-ups in one call
- Checks each edit with your language server and tells the agent what it broke, in that file and in the files that use it.
  - uses the one on your PATH: rust-analyzer, basedpyright, pyright, ruff, the TypeScript server, vtsls, gopls or clangd
  - a server that runs your project's code, like rust-analyzer, asks once per project; `--no-diagnostics` turns it off
  - not shown to help yet: on 30 Python bug fixes a small model fixed 33 of 60 with the checks and 35 of 60 without, inside the noise ([test L](benchmarks/README.md))
  - `--lookup`, or `"lookup": true` in your settings, lets the agent ask the server where a name is defined, where it is used and what it is; off unless asked for: offered to a small model in 60 bug-fix runs, it was never called ([test L2](benchmarks/README.md))
- Steer it mid-task: your message reaches the agent before its next step.
  - `ibexx chat`, then type while it works
- Revert to any save point, without touching your git history.
  - `ibexx undo` puts back what the last run changed
  - `ibexx undo --all` goes back to where the conversation began
  - `ibexx restore <id>` goes to any save point
  - `ibexx fork <id> <dir>` writes a save point out as a new folder
- You decide what runs without asking: file edits, network, shell commands.
  - `--allow read,write` reads and edits without asking, and still asks before commands and the network
- Agent telemetry in the app: context used, tokens, cache hits, cost and time.
- Shortens a long session by dropping the output of old tool calls past 100,000 tokens; your messages and its replies stay word for word.
  - a summary is written only when nothing is left to drop; `--shorten-at 0` never shortens
- Runs on Claude, your ChatGPT plan, or any OpenAI-style endpoint, local models included.
  - `ibexx chat --provider anthropic --model claude-opus-5-5` with `ANTHROPIC_API_KEY` set
  - `ibexx login chatgpt`, then `ibexx chat --provider chatgpt --model <one it lists>`
  - `ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder` for a local model through Ollama
  - `--fallback claude-sonnet-5-5` answers when the main model is overloaded or rate limited
- Uses your Claude Code skills and slash commands, takes hooks in Claude Code's format, and runs MCP servers.
  - `ibexx skills` lists the skills it found
  - `--mcp name=command` starts an MCP server; `--mcp name=https://...` reaches one over HTTP
  - `--mcp-header 'name=Authorization: Bearer ${TOKEN}'` sends a token, read from that environment variable
- Starts in **47 ms** on Windows · **22,800** lines of Rust · **26** dependencies · Windows · macOS · Linux

Docs: [ibexx.dev/docs](https://www.ibexx.dev/docs)
