# Results: the list of sessions as sessions pile up

Run on 2026-12-06 after PREREG.md. Release build of the bench (`perf/src/bin/session_list.rs`), this PC. Raw output: `before.log`, `after.log`; the lists: `before-N.txt`, `after-N.txt`.

## Before (main at 2e77379)

| sessions | first call | calls 2 to 6 (ms) | median |
|---|---|---|---|
| 50 | 693 ms | 65.3 64.6 62.6 61.0 72.4 | 64.6 ms |
| 300 | 4,084 ms | 281.2 233.9 283.2 231.2 222.0 | 233.9 ms |
| 1000 | 14,955 ms | 843.0 813.0 1045.1 1088.1 911.7 | 911.7 ms |

"Needs fixing" bar (median above 100 ms at 300): met, 233.9 ms. Prediction (150 to 600 ms at 300; 0.5 to 2 s at 1000): held.

## After (a small piece of each log first, only the person's lines made out, one open per log)

| sessions | first call | calls 2 to 6 (ms) | median |
|---|---|---|---|
| 50 | 626 ms | 12.4 12.1 11.6 14.3 12.4 | 12.4 ms |
| 300 | 3,743 ms | 87.4 61.2 107.0 94.2 79.4 | 87.4 ms |
| 1000 | 13,047 ms | 211.6 208.8 199.0 198.5 192.0 | 199.0 ms |

The lists are identical to the ones from before (`cmp` on all three).

Bar for the fix (median under 30 ms at 300): NOT met. 87.4 ms, 2.7 times faster than before, 4.6 times at 1000. What is left is opening the files (three opens or stats a session on Windows). The first call barely moved (4.1 s to 3.7 s): it is dominated by the first open of files that were written a moment earlier, which on this PC goes through the virus scanner. That is an artefact of the bench as much as a property of the code; how a real pile of old session files behaves on a first open after a restart was not measured.

Not done: keeping the list in memory between calls (one stat a session instead of three). Left out because the second change below takes the wait off the window whatever its length.

## Addendum: off the window's thread

Real window, a folder with 400 sessions of about 1 MB, `sessions` and then `has_key` asked at once, three rounds.

| build | sessions (ms) | has_key (ms) |
|---|---|---|
| installed 0.9.0 | 879, 369, 349 | 879, 369, 349 |
| this branch (debug build) | 221, 160, 163 | 4, 2, 2 |

Bar (has_key under 50 ms while sessions takes longer): met. Prediction held. Before the change every request to the engine waited behind a slow one, and so did the window. The same change covers `open_session`, `restore`, `file_diff` and `rules`; only `sessions` was timed.
