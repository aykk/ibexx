# Results: open choices on the plan before the work starts

Run on 2026-12-14 from 17:43 to 17:46, after PREREG.md, written 2026-12-14 17:47. deepseek-v4.1-flash-fast through the recorder. OLD at 0f7385ec, NEW at b6d20961 (this branch). Raw output: `run.log`, every run and every entry: `collect.log`.

| arm | runs with a `decided` entry | entries | replies a run, median | runs that changed a file |
|---|---|---|---|---|
| OLD | 4 of 12 | 6 | 5 | 0 |
| NEW | 12 of 12 | 23 | 5 | 0 |

Bar met: NEW 12 of 12 (bar 9) and 8 more than OLD (bar 5), replies level, nothing changed. Prediction held (OLD 1 to 4, NEW 9 to 12).

Every entry of NEW's is a choice the request left open, not a step of work. Examples: "Name the subcommand `export`; write to stdout by default and support `--out FILE`"; "matching is exact and case-sensitive; when `list` is given several tags, a note must have all of them"; "Returns True/False rather than raising, matching get()'s None for a missing note"; "case-insensitive substring match over title and body". The same request got different choices in different runs (tags case-sensitive in two runs of three, lowercased in one), which is the case for showing them before the work.

Money: 0.3 cents by the recorder.

Limits: one small model, one small project, four requests, three runs each. Only planning turns are changed: a turn that starts working at once still marks a choice only when it updates its plan.
