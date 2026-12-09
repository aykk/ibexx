# Results: a planning turn for a message that needs no work

Run on 2026-12-06 after PREREG.md, branch fix/bug-hunt-4, claude-haiku-5-5. Raw output: `run.log`.

| case | run | reply | model replies | tool calls | greet.py | pass |
|---|---|---|---|---|---|---|
| A (pong) | 1 | "pong" | 1 | none | hello | yes |
| A (pong) | 2 | "pong" | 1 | none | hello | yes |
| B (change) | 1 | a plan in words | 3 | read_file, set_plan | hello | yes |
| B (change) | 2 | a plan in words | 3 | read_file, set_plan | hello | yes |

4 of 4, bar met, prediction held. Before the change (one run, in the real-window check): case A took 4 model replies with list_dir, read_file twice and set_plan.
