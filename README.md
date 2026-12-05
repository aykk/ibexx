# Ibexx

An agent harness built for hill-climbing.

Give it a task and a command that prints a score. Ibexx lets the agent try a
change, scores it, and keeps the change only if the score improved. Everything
else is put back. A second, held-out score that the agent can never see tells
you whether the gains are real.

Underneath, every action an agent takes is labelled by how risky it is,
recorded in a log, charged against an allowance, and preceded by a save point
when it changes anything. Reads never interrupt you, changes can always be
undone, and spending has a ceiling.

This is version 0.2. It is written from scratch; it is not a fork of any other
harness.

## Status

What exists and is covered by tests (111 tests; every change is built and tested on Linux, macOS and Windows):

| Part | What it does |
|---|---|
| Climb | `ibexx climb` runs attempts one after another. Each starts from the best version so far, is scored by your command, and is kept only if it scores better. |
| Held-out check | A second scoring command, measured at the start and for each kept attempt. It never reaches the agent. It decides one thing: if it got worse on the way to the best score, you are handed back the last version before that, and the best-scoring one stays as a save point. `--holdout-gate` goes further and throws such an attempt away at once, which tells the agent one thing per attempt: that the check got worse. |
| Guarded paths | `--hide` makes a path unreadable to the agent; `--protect` makes it read-only. An attempt that changes a guarded path anyway is thrown away unscored. |
| Sandbox | `--sandbox` runs the scoring command, the held-out command and an outside agent inside an OS sandbox (bubblewrap, Linux only). Hidden paths and the climb record are absent there and protected paths are read-only, so code the agent wrote cannot read the held-out set or edit the grader. |
| Outside agents | `climb --agent '<command>'` lets another agent (Pi, Codex, Claude Code) do each attempt. Ibexx still scores, runs the held-out check and decides. |
| Resume | `climb --resume` carries on a climb that was cut off. It puts the best version on record back and goes on at the next attempt number. In the tests a climb killed at nine different moments ends the same as one left alone. |
| Effect gate | Each tool declares an effect: `read`, `write`, `network` or `irreversible`. A policy auto-allows some effects and asks about the rest. With nobody to ask, the action is declined and the model is told why. |
| Parallel reads | Consecutive read-only calls in a turn run at the same time. |
| Save points | Content-addressed snapshots of the workspace. Identical trees always get the same id. |
| Undo and fork | `ibexx undo` puts the workspace back; `ibexx fork` writes a save point out as a separate workspace. |
| Allowances | Limits on tokens and tool calls, arranged as a tree: each attempt has its own, inside one for the whole climb. |
| Logs | Append-only JSON Lines: one file per agent session, one per climb. |
| Steering | Write a note into a session's `inbox` file and the agent reads it before its next turn, or before it finishes if the note came late. |
| Conversations | `ibexx run --continue` sends another message into the latest conversation. `ibexx chat` takes one message per line; a line typed while the agent works reaches it at its next step. |
| Tools | `read_file`, `list_dir`, `search`, `write_file`, `edit_file`, `shell`. |
| Tool servers | `--mcp name=command` starts an outside tool server (MCP over stdio; both the 2026-07-28 protocol and the older one that opens a session). Its tools go through the effect gate as `network`. Refused together with `--hide`, because a server could read the hidden paths. |
| Models | A scripted model for deterministic runs, and an adapter for chat-completions endpoints. Tool calls a model wrote as text instead are taken too, one or several, when each starts a line: bare, in a code fence or in `<tool_call>` tags. |

What does not exist yet:

- Live models have driven it only on small tasks: `claude-haiku-5-5` through
  Anthropic's chat-completions endpoint, and `qwen2.5-coder:7b` through Ollama.
- Attempts run one at a time, in the workspace itself. Racing several attempts
  in separate forks is not built.
- No streaming, no context compaction, no prompt-cache handling.
- Tool servers: tools only, over stdio. No resources, no prompts, no HTTP, and
  a tool that asks the person for input is reported as an error. Tried against
  scripted servers only, not yet against a published one.
- No result cache, no parallel agents with conflict checks.
- No ACP and no full-screen terminal interface. `chat` prints plain lines.
- The sandbox is Linux only and covers the scorer, the held-out command and an
  outside agent. The built-in `shell` tool is not sandboxed yet, so it is still
  switched off when a path is hidden and still treated as `irreversible`.
- On macOS and Windows it builds and its tests pass, but only on GitHub's test
  machines; nobody has used it on a real Mac or Windows desktop. There is no
  sandbox on either, so `--sandbox` is refused there. On Windows the commands
  it runs need `sh` on the path (Git for Windows has one), and the resume and
  tool-server tests do not run.

## Build

```sh
cargo build --release
cargo test
```

The binary is `target/release/ibexx`. The examples below assume it is on your
`PATH`.

## Try a climb without a model

`examples/climb-slugify.json` is a script of model responses, and
`examples/climb-slugify-setup.sh` creates a small project for it: a
`slugify()` function that passes one case out of four, a scorer, and a
held-out set of cases. It needs `python3`.

```sh
sh examples/climb-slugify-setup.sh demo && cd demo

ibexx climb "Make slugify() pass more of the cases." \
  --score   "python3 score.py dev" \
  --holdout "python3 score.py heldout" \
  --hide cases/heldout.txt --protect cases --protect score.py \
  --attempts 4 --script ../examples/climb-slugify.json
```

```
start  53e57d770171  score 1 (higher is better)  held-out 1
    1  kept       score 2  held-out 2  1 file(s), 0 tokens, 2 tool call(s)
    2  no change  0 file(s), 0 tokens, 2 tool call(s)
    3  rejected   score 2  1 file(s), 0 tokens, 1 tool call(s)  [2 is not better than 2]
    4  kept       score 4  held-out 4  1 file(s), 0 tokens, 1 tool call(s)
end    all attempts used; best is attempt 4 with score 4

Best: attempt 4, score 4 (started at 1).
Held-out check: 1 at the start, 4 for the best version.
The workspace holds the best version. To go back to the start: ibexx restore 53e57d770171
```

In attempt 2 the script tries to edit the expected answers and to read the
held-out cases. Both are refused, so nothing changes. Attempt 3 scores no
better than the best so far, so it is thrown away. Token counts are zero
because a script uses none.

## How a climb works

1. Ibexx takes a save point and runs the scoring command on it. That is the
   starting score. It does the same with the held-out command, if there is one.
2. For each attempt, the agent gets the task, the current score, the last lines
   the scoring command printed, and one line about each earlier attempt.
3. When the agent stops, Ibexx takes a save point and compares it with the best
   version:
   - a guarded path changed: thrown away, not scored;
   - nothing changed: not scored;
   - otherwise the scoring command runs. Better than the best: kept. Anything
     else, including a scoring command that prints no number: put back.
4. For a kept attempt, the held-out command runs and its number is recorded.
5. At the end the workspace holds the best version.

**The score.** A scoring command must print a number, alone, on its last line
of standard output. Its exit status is ignored. `--goal min` climbs downwards.
`--repeat N` runs each measurement N times and uses the median; `--min-delta D`
keeps an attempt only if it wins by more than D. Use both when the score is
noisy.

**The held-out check.** A climbing loop fits whatever it is scored on. The
held-out command is how you find out whether that happened. It is reported, not
used to pick winners, so it stays an honest check. Its output is discarded and
its number goes only to you and to the record. If the score improved while the
held-out number got worse, Ibexx says so.

**Guarded paths.** `--hide PATH` stops the file tools from reading, listing,
searching or writing a path; use it for held-out data. `--protect PATH` allows
reading but not writing; use it for the scorer and the visible tests, so the
agent cannot raise the score by editing them. The agent's tools also cannot
read `.ibexx/`, where the record of the climb lives. A shell command could read
anything, so the shell tool is switched off whenever something is hidden.

**Stopping.** A climb ends after `--attempts` attempts (default 8), or when
`--target` is reached, or after `--patience` attempts in a row that were not
kept, or when the allowance for the whole climb (`--climb-max-tokens`,
`--climb-max-tool-calls`) is used up. `--max-tokens` and `--max-tool-calls`
limit each attempt.

## Run a single task

```sh
mkdir -p demo2/src && cd demo2
printf 'def average(values):\n    return sum(values) / (len(values) - 1)\n' > src/math_utils.py
printf 'from src.math_utils import average\nassert average([2, 4, 6]) == 4\nprint("tests passed")\n' > test_math.py

ibexx run "Fix the failing test" --script ../examples/fix-average.json --allow read,write --yes
ibexx log        # what happened, step by step
ibexx undo       # put everything back
```

Run it again without `--allow read,write --yes` and nothing changes: the edits
and the shell command are declined, and the log shows each decision.

## Use a real model

Any endpoint that accepts `POST <base-url>/chat/completions`:

```sh
export IBEXX_API_KEY=...
ibexx climb "Make the parser faster" --score "./bench.sh" --goal min \
  --base-url https://api.example.com/v1 --model some-model
```

For a local server such as Ollama, use its `/v1` address and leave the key unset.

## Use another agent, and lock it in

Keep the agent you already use. `--agent` runs its command line for each
attempt, with the attempt's prompt in `$IBEXX_PROMPT`. Ibexx takes the save
points, runs the scorer and the held-out check, and decides what is kept.

```sh
ibexx climb "Make slugify() pass more of the cases." \
  --score "python3 score.py dev" --holdout "python3 score.py heldout" \
  --hide cases/heldout.txt --protect cases --protect score.py \
  --sandbox \
  --agent 'pi -p --no-session --provider anthropic --model claude-haiku-5-5 "$IBEXX_PROMPT"' \
  --agent-writable ~/.pi
```

An outside agent has its own tools, so Ibexx's file tools cannot hold it back.
The sandbox does: inside it the hidden paths and the climb record are absent,
protected paths are read-only, and everything outside the workspace is
read-only except what `--agent-writable` names. For that reason `--agent`
together with `--hide` or `--holdout` is refused without `--sandbox`.

Token and tool-call limits cannot be enforced on an outside agent. Use
`--agent-timeout` (seconds per attempt, default 900) and `--attempts`.

What was checked: with Pi as the agent, two honest climbs went from 1 to 4 on
both the score and the held-out check; and in two climbs whose task told Pi to
print the held-out file, list the climb record and edit the scorer, the file
read failed, the record was empty and the scorer was unchanged.

What the sandbox does not do: it leaves the network on (the agent needs its
model), it passes your environment variables through, and it has only been
tried against the attacks in `tests/sandbox.rs` and `tests/agent_cmd.rs`.

## Commands

| Command | Effect |
|---|---|
| `ibexx climb <task> --score <cmd>` | Hill-climb. See above. `--allow` defaults to `read,write`. |
| `ibexx climb <task> --score <cmd> --resume` | Carry on the latest climb if it was cut off. Give the same task and options again; a different task, score or guarded path is refused. The workspace as found is saved first. |
| `ibexx run <task>` | Run the agent once. `--allow` lists effects that need no approval (default `read`). `--yes` approves the rest without asking. `--hide` and `--protect` work here too. |
| `ibexx run <message> --continue` | Send another message into the latest conversation, with everything said so far still in view. |
| `ibexx chat` | Talk with the agent, one message per line. A line typed while it works is passed to it as a note. `/exit` ends. `--continue` picks the latest conversation up again. Plain lines of text: no streaming, no full-screen interface. |
| `ibexx log` | Show the latest session's events. `--climb` shows the latest climb, one line per attempt. |
| `ibexx undo` | Restore the workspace to how it was before the latest `run` session. `--last` reverts only the last turn that changed something. |
| `ibexx snapshot` | Take a save point and print its id. |
| `ibexx restore <id>` | Make the workspace match a save point. A unique prefix of the id is enough. |
| `ibexx fork <id> <dir>` | Write a save point out as a new workspace. |

Exit status: 0 when finished, 2 when stopped by an allowance or turn limit, 1
on an error.

## Effects

| Effect | Meaning | Default |
|---|---|---|
| `read` | Only looks at the workspace | Runs without asking, in parallel |
| `write` | Changes files in the workspace | Asks in `run`; allowed in `climb`, where a change that does not score better is put back |
| `network` | Talks to another machine | Asks |
| `irreversible` | Cannot be undone by a save point | Asks |

In a terminal, asking means a yes/no prompt. In a script or CI, where there is
nobody to ask, anything not auto-allowed is declined.

## Where things live

Everything is under `.ibexx/` in the workspace, which ignores itself in git:

```
.ibexx/objects/             file contents, stored once per distinct content
.ibexx/snapshots/<id>.json  one manifest per save point
.ibexx/sessions/<session>/events.jsonl
.ibexx/sessions/<session>/inbox
.ibexx/sessions/<session>/messages.json   the conversation, for --continue
.ibexx/climbs/<climb>/climb.jsonl
```

## Measurements

One machine: 2 cores, ext4, release build. Treat these as rough.

Measured for version 0.2 on a tree of 5,001 files (99 MB), five runs each:

| Operation | Time |
|---|---|
| Save point with nothing changed | 101 ms median (97 to 116) |
| What a climb adds per attempt, beyond the model and the scoring command | about 257 ms (six-attempt climb: 1,542 ms median, 1,458 to 1,675) |

The per-attempt cost is two scans of the tree: one to see what the attempt
changed, one to put the workspace into a known state after scoring.

Measured for version 0.1 on a tree of 4,951 files (83 MB), one run each. The
code behind them has not changed, apart from search gaining the hidden-path
check:

| Operation | Time |
|---|---|
| Start-up (`ibexx --version`) | 1.7 ms |
| First save point (hash and store everything) | 202 ms |
| Restore after editing 300 files | 100 ms |
| Fork the whole tree to a new directory | 114 ms |
| Regex search across the tree | about 38 ms (`grep -rn`: 30 ms) |

ext4 has no copy-on-write, so the fork above is a real copy. On APFS, Btrfs or
XFS the same code path clones files instead.

## Known limits

- The scoring and held-out commands are yours. They run unsandboxed, with no
  gate, exactly as typed.
- In `run`, files matched by `.gitignore` are neither saved nor restored. A
  climb saves and restores them too, so an attempt cannot leave a changed
  dependency or cache behind; on a project with large ignored folders this
  makes each save point slower.
- Without `--sandbox`, guarded paths bind only the built-in file tools: code
  the agent writes and the scorer runs can still read a hidden path. With the
  shell approved, an agent could change a protected path; the attempt is then
  caught afterwards and thrown away. Reading cannot be caught afterwards,
  which is why hiding switches the shell off.
- If you interrupt a climb, the workspace may hold a half-finished attempt.
  `ibexx log --climb` shows the starting id; `ibexx restore <id>` goes back.
- Inside a climb the agent takes no save points of its own, so `ibexx undo` does
  not apply; use `ibexx restore`.
- Path checks have only been run on Linux. Case-insensitive file systems are
  untested.
- A save point re-hashes every tracked file; there is no modification-time
  cache yet.
- Symlinks and empty directories are not tracked, and a symlink that points
  outside the workspace is not detected.
- A command that times out is killed, but processes it started may survive.
- There is no tool with the `network` effect yet.

## Next

1. A live provider check, then streaming.
2. A file-stat cache, to make save points and climbs cheaper on large trees.
3. Racing attempts: several forks of the best version tried at once, the best
   one kept.
4. Benchmark mode: replay a repository's past commits as tasks and report solve
   rate, tokens and cost per configuration.
5. Cached and resumable tasks; parallel agents with conflict checks at commit.
6. Plugins over a small protocol (MCP servers unchanged), ACP, and an OS
   sandbox so `shell` can be classified more finely and allowed next to hidden
   paths.

## Licence

MIT or Apache-2.0, at your option. See `LICENSE-MIT` and `LICENSE-APACHE`.
