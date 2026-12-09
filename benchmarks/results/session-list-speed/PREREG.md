# How long the list of sessions takes as sessions pile up

Written 2026-12-06, before the first run.

## Question

`sessions::list` reads up to 256 KB from each end of every session's log, and the app asks for the list when a folder is shown and after every turn. With a daily user's pile of sessions, is that slow enough to feel?

## Method

- Bench program: scratchpad `perf/src/bin/session_list.rs`, release build, this Windows 11 PC (i7-13700HX, NVMe).
- A workspace with N session folders, each with a small `messages.json` and an `events.jsonl` of about 1 MB made of realistic lines (a `session_start`, tool results of about 2 KB, a `user_message` every 40 lines, a final `model_response`). N = 50, 300, 1000.
- `sessions::list(home, workspace)` timed 6 times in a row in one process. The first call is reported apart (colder file cache); the metric is the median of calls 2 to 6.

## Bar

- "Needs fixing" if the median at N = 300 is above 100 ms.
- If it is fixed: median at N = 300 under 30 ms, and the list is identical to the one from before (same names, order, first and last words, times) on the same folders.

## Prediction

300 sessions: 150 to 600 ms. 1000 sessions: 0.5 to 2 s.

## Limits

One machine, synthetic logs, a warm disk cache after the first call. A real pile of sessions on a slower disk or with a virus scanner in the way would be slower, not faster.

## Addendum, written before its run: is the list off the window's thread?

Every command of the app ran on the window's own thread, so a slow one holds up every other request and the window itself. Change under test: `sessions`, `open_session`, `restore`, `file_diff` and `rules` run on a worker thread.

- Method: a folder with 400 sessions of about 1 MB each. In the real window the page asks for `sessions` and, at once after it, for `has_key` (which takes no time by itself), and times both. Before: the installed 0.9.0. After: a build of this branch.
- Metric: how long `has_key` takes to come back.
- Bar: after the change `has_key` comes back in under 50 ms while `sessions` takes longer than that.
- Prediction: before, `has_key` takes about as long as `sessions`; after, under 20 ms.
