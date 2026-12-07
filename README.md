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
  <a href="https://github.com/aykk/ibexx/actions"><img src="https://img.shields.io/github/actions/workflow/status/aykk/ibexx/ci.yml?style=flat&colorA=222222&colorB=3FB950" alt="CI"></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-58A6FF?style=flat&colorA=222222" alt="License"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/Tauri-24C8DB?style=flat&colorA=222222&logo=tauri&logoColor=white" alt="Tauri"></a>
  <a href="https://x.com/4aykk"><img src="https://img.shields.io/badge/follow-%404aykk-000000?style=flat&logo=x&logoColor=white" alt="Follow @4aykk on X"></a>
</p>

<p align="center">
  <a href="https://www.ibexx.dev">ibexx.dev</a> · built by <a href="https://x.com/4aykk">@4aykk</a>
</p>

Ibexx is a coding agent harness, like Claude Code or Pi. It runs in your terminal or as a desktop app, on Claude or on any model you point it at.

It is built for work where you have a number to push up: accuracy, speed, tests passed. You give it the command that prints that number. Ibexx tries a change, runs your command, and keeps the change only if the number went up. Then it checks the result on tests the agent never sees.

**7.0 MB** command line · starts in **37 ms** · **13,800** lines of Rust · **9** dependencies · Windows · macOS · Linux

![The Ibexx desktop app after a hill-climb on Fashion-MNIST](assets/app.png)

## Install

Download the desktop app for [Windows](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-windows-x64-setup.exe) or [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-macos.dmg). The Mac build is a bit buggier: if you use it on a Mac, please let me know how it went.

Or build the command line with Rust's `cargo`. This works on Windows, macOS and Linux:

```sh
cargo install --git https://github.com/aykk/ibexx ibexx
```

Then give it an Anthropic API key and start a chat in your project's folder:

```sh
export ANTHROPIC_API_KEY=...
ibexx chat --provider anthropic --model claude-opus-5-5
```

## Benchmarks

I ran Ibexx, Pi and Claude Code on the same 30 bug fixes from real GitHub projects (SWE-bench Verified). Each tool did every fix twice, on Opus 5.5, with the same prompt. A fix counts as solved when the project's own tests for that bug pass. Cost is what each tool's requests come to at the API's list price.

|                         | Ibexx | Pi    | Claude Code |
| ----------------------- | ----- | ----- | ----------- |
| bug fixes solved, of 60 | 49    | 48    | 52          |
| cost per fix            | $0.12 | $0.11 | $0.18       |
| tokens per fix          | 81k   | 71k   | 227k        |
| seconds per fix         | 58    | 58    | 62          |

Claude Code solved 3 more than Ibexx and 4 more than Pi. With 30 tasks that is too close to call. On cost, Ibexx and Pi are about the same, and Claude Code costs about 1.7 times as much per fix as Ibexx. This is one model and one kind of task.

## Built for hill-climbing and long sessions

### 01 · Only keeps code that beats your benchmark

Ask an agent to raise a score and it can get there the wrong way: it tunes to the exact rows it is scored on, or it edits the scoring script. `ibexx climb` takes the scoring out of the agent's hands.

```sh
ibexx climb "raise the validation accuracy of train.py" \
  --score "python score.py dev" --holdout "python score.py heldout" \
  --hide data/heldout --protect score.py --attempts 10
```

`--score` is your command that prints the number. After every attempt Ibexx runs it and keeps the change only if the number went up. If it didn't, the files go back to how they were. `--holdout` is a second command that scores on data the agent can't open (`--hide` keeps that folder out of its sight, and `--protect` stops it editing the scorer). If the score the agent sees went up and the hidden one did not go up with it, Ibexx hands you the earlier version.

This is a real record of one climb, printed by `ibexx log --climb` and trimmed:

```
start  score 85.303 (higher is better)  held-out 84.292
    1  kept       score 91.68   held-out 91.757
    2  rejected   score 91.68   [91.68 does not beat 91.68 by more than 0.05]
    3  kept       score 91.757  held-out 91.213
    ...
end    best is attempt 3 with score 91.757;
       the held-out check got worse, so attempt 1 is handed back
```

Attempt 3 had the best score the agent could see (91.757). Its hidden score fell from 91.757 to 91.213, so the climb ended on attempt 1.

On Fashion-MNIST, a set of clothing photos to classify, a climb with Opus 5.5 made 8 attempts in 14 minutes for about $0.48 and kept 7 of them. Accuracy went from 85.7% to 90.3%, and from 84.7% to 89.9% on the hidden test set.

### 02 · A plan checked against what really ran

The side panel shows the agent's plan: the goal, the steps done, the step it is on, the steps left, and every choice it made without asking you. The agent writes that plan. Ibexx then checks it against the log of what actually ran. If the agent ticks off a step and the command for it failed, the tick is flagged. If the agent has done six things since it last updated the plan, the panel says "Plan last updated 6 steps ago". If it finishes without reporting on a step, that step is marked "not reported".

<p>
  <img src="assets/status-working.png" alt="The plan while the agent works" width="270">
  <img src="assets/status-behind.png" alt="A plan six steps behind" width="270">
  <img src="assets/status-done.png" alt="The plan when the work is done" width="270">
</p>

### 03 · Change your mind mid-task

You don't have to stop the agent or wait for it to finish. Type a message while it works and Ibexx hands it over before the agent's next step. The message shows "Read" once the agent has it.

In the run below I told it partway through to keep training under 20 seconds instead of 60. It timed the version it had already kept (9.3 seconds), and every attempt after that stayed under 20.

![A note sent mid-task, marked Read](assets/steer.png)

I tested this against Claude Code and Pi: 12 small jobs, each with one change of mind sent mid-task, twice each on Opus 5.5. All three followed the change 24 times out of 24, so on short jobs it is a tie.

### 04 · Revert to any point

Before the agent changes files, Ibexx takes a save point of the folder. Save points live in `.ibexx/` and leave your git history alone. In the app, pick one from the side panel and press Restore. On the command line:

- `ibexx undo` puts back what the last run changed.
- `ibexx undo --all` goes back to where the conversation began.
- `ibexx restore <id>` goes to any save point.
- `ibexx fork <id> <dir>` writes a save point out as a new folder.

An undo first saves what is there now, so you can undo the undo.

### 05 · You decide what it can do without asking

Ibexx sorts everything the agent tries into four kinds: reading files, changing files, using the network, and running shell commands. By default it reads and edits files without asking, and asks you before it runs a command or goes online. The side panel has a switch for changing files, for the network and for shell commands. Only you can flip them: the agent has no tool that touches them. You can flip one while the agent works, and every flip is written to the session's log.

<img src="assets/gate.png" alt="The gate's switches" width="300">

### 06 · Agent telemetry

While it works, the app shows how full the context window is, tokens in and out, the share of the prompt read from cache, the cost in dollars, and the time taken. Prompt caching is on by default, which matters most in long sessions: one 54-message session on Haiku 5.5 cost $4.31 with caching off and about $0.50 with it on.

### 07 · Small

The command line is a single 7.0 MB file that starts in 37 ms on my PC. There is no Node or Python to install first. The Windows installer for the desktop app is 3.9 MB. The app and the command line share sessions, so one you started in the app carries on in a terminal with `ibexx run --continue`.

### 08 · Any model

Ibexx talks to Anthropic's API, to Gemini (`--provider gemini`, with your key in `GEMINI_API_KEY`), or to any server with an OpenAI-style chat-completions endpoint. That includes a local model, for example through Ollama:

```sh
ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder
```

## What else is in it

- **Rules files.** Ibexx reads `IBEXX.md`, `AGENTS.md` or `CLAUDE.md` in your project folder, and `rules.md` in `~/.ibexx`, and sends them with every request. If you edit one mid-session, the agent gets the new version.
- **Skills.** Ibexx loads skills (folders with a `SKILL.md`) from its own folder and from the folders of Claude Code, Codex and Antigravity, including the skills inside installed Claude Code plugins. `ibexx skills` lists what it found. The app asks once whose skills to bring over.
- **MCP servers.** `--mcp name=command`, or the `mcp` list in your settings, starts a tool server and gives its tools to the agent, in the terminal and in the app. Ibexx asks you before each call.
- **Your own commands.** A markdown file in `~/.ibexx/commands`, `~/.claude/commands`, `~/.codex/prompts` or the project's `.claude/commands` is a command: `/review src/main.rs` sends that file's text, with `src/main.rs` put where it says `$ARGUMENTS`. Typing `/` and a skill's name asks the agent to use that skill.
- **Effort.** `--effort low|medium|high|xhigh|max`, or the model menu in the app, sets how hard the model thinks. Left unset, the model's own default applies (medium on Opus 5.5).
- **A model per job.** `--plan-model` runs planning turns on another model than the work, and `--consult-model` and `--web-model` pick the helpers' models.
- **Web.** On Anthropic models the agent can search the web and read pages and PDFs. Lookups run on Haiku 5.5 unless you set `--web-model`.
- **Images.** Paste screenshots into the app, and the agent can open image files itself. Anthropic models only.
- **Helper agents.** The agent can send helpers to read through the code and report back, several at once. On Anthropic they run on Haiku 5.5 unless you set `--consult-model`.
- **Memory.** The agent can keep a note about your project for later sessions, after you say yes. `ibexx memory` lists them.
- **Hooks.** Your own commands, run before and after a tool call, when you send a message, when a session starts and when the agent is about to stop. They go in your settings file in Claude Code's format, so a Claude Code `hooks` block can be pasted in as it is: a hook for `Bash` also catches Ibexx's `shell`. A hook can block a call, change its input, or send the agent back to work.
- **Background commands.** The agent can start a command that keeps running, such as a dev server or a long test run, read what it prints later and stop it. It is told when one ends, and every one ends when Ibexx does.
- **Settings.** `~/.ibexx/settings.json` holds your provider, model, effort, what runs without asking, MCP servers and skill folders. `ibexx settings` shows it.
- **Sandbox for the scorer.** On Linux, `--sandbox` runs the scoring and held-out commands inside bubblewrap, so the code they run can't read hidden files or change protected ones.

## Why

I have ADHD. I start with a decent brief, then keep having new ideas and steering in new directions while the agent works, usually in one long session per project. Other harnesses drifted when I worked like that, and I couldn't tell where they were or what they had decided for me. Ibexx is the harness I always wished I had.

## Not there yet

- Drift isn't fixed. In my long-session tests (155 messages on one project, with rules I changed along the way) Ibexx sometimes kept following a rule after I had replaced it. So did Claude Code and Pi.
- A message sent mid-task is read before the agent's next step. If the agent is in the middle of a 10-minute command, the message waits for that command to end.
- The desktop app runs one session at a time, and `climb` is command line only for now.
- Summarising a long conversation to save money is off by default (`--shorten-at` turns it on). In my test it cut the cost of a 155-message session to about an eighth, and the agent broke my rules more often afterwards.
- Helper agents can read files and report back. They can't edit yet.
- There is no sign-in with a Claude or ChatGPT subscription. You need an API key or a local model.
- The sandbox covers the scoring commands, on Linux only. The agent's own shell commands are held back by the permission switches, not by a sandbox.
- No language server and no editor plugin yet. Hooks are command hooks only, for five events.
- No built-in Bedrock or Vertex provider. `--provider gemini` is new and tested against a stand-in server only, not yet on a real Gemini account; pictures are not passed to Gemini.
## License

MIT or Apache-2.0. The name is set in Monaspace Xenon (SIL Open Font License). The search tool is built on ripgrep's `ignore` and `regex` crates by Andrew Gallant ([BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep)).
