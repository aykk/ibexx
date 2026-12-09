# Results: what one small message costs in three harnesses

Run on 2026-12-06 after PREREG.md. WSL, claude-haiku-5-5, Claude Code 2.1.337 (fresh config folder), Pi 1.8.0, Ibexx at branch fix/undo-last-run (Linux debug build). Raw output: `run.log`. Script: scratchpad `pong_cost.sh`.

Message: "Reply with exactly the word pong." Every run answered "pong" in one model request with 4 tokens written.

| tool | run | new | written to cache | read from cache | read in all | cost by its own report |
|---|---|---|---|---|---|---|
| Claude Code | 1 | 2 | 6,143 | 11,962 | 18,107 | $0.000890 |
| Claude Code | 2 | 2 | 3,495 | 14,780 | 18,277 | $0.000587 |
| Claude Code | 3 | 2 | 0 | 18,275 | 18,277 | $0.000185 |
| Pi | 1 | 4 | 2,342 | 0 | 2,346 | $0.000295 |
| Pi | 2 | 4 | 0 | 2,342 | 2,346 | $0.0000258 |
| Pi | 3 | 4 | 0 | 2,342 | 2,346 | $0.0000258 |
| Ibexx | 1 | 4 | 0 | 2,569 | 2,573 | not reported by the command line |
| Ibexx | 2 | 4 | 0 | 2,569 | 2,573 | |
| Ibexx | 3 | 4 | 0 | 2,569 | 2,573 | |

Ibexx's cache was already warm from earlier runs of the day (the same brief and tools), so it shows no cache write. Projected at the prices the other two tools' reports imply (cache read $0.01, input $0.10, output $0.50 per million tokens): about $0.000028 a run with a warm cache.

Predictions held: Ibexx about 2.6k (2,573), Pi 2k to 5k (2,346), Claude Code 15k to 30k (18.3k).

Read: Claude Code sends about 7 times what Ibexx sends with every request, Pi about 9% less than Ibexx. This is the fixed part only. Claude Code ran with a fresh configuration: plugins, skills and tool servers in a real setup add to its figure.
