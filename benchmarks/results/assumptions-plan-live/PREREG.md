# Open choices on the plan before the work starts

Written 2026-12-14 17:40, before any run.

## Question

The owner asked that the assumptions an agent makes on a spec be there to approve, reject or correct before it builds. In a planning turn (`--plan-first`, the app's Plan mode) the agent was told to say in prose what it is unsure of; the app's Assumptions part lists only what the plan marks `decided`. The planning turn's words now ask for each choice the request leaves open to go on the plan as `decided`. Does a small model then put its open choices there, where the person can correct them before the work?

## Method

- A small Python project, `notes` (a note store in a JSON file, a command line, two tests), written fresh for every run by `run.sh`.
- Four requests that leave choices open: export the notes to CSV; tags with a filter on the list command; deleting a note; a search command.
- Two arms, three runs of each request: OLD, Ibexx at main 0f7385ec (the binary of test Z4's BASE); NEW, the same with the planning turn's new words (this branch). `ibexx run --plan-first`, model deepseek-v4.1-flash-fast through the recorder, a fresh folder and home a run, the same jail as test Z4, a 5-minute cap.
- Read from each run's own event log: the last `set_plan` of the turn and its `decided` entries, the model's replies, and whether any file changed.

## Metric and bar

- Runs whose last plan holds at least one `decided`, of 12 an arm.
- Bar: NEW at least 9 of 12, and at least 5 more than OLD. NEW's median replies a run at most 2 above OLD's. No file changed in any run.
- Every run is reported, and every `decided` entry is quoted.

## Prediction

OLD 1 to 4 of 12, NEW 9 to 12. Replies level. No file changed. How it would fail: the model puts its questions in prose as before, or marks steps `decided` with things that are not choices ("read the store").

## Limits

One small model, four requests on one small project, three runs each. Whether an entry is a real choice is my reading; they are all quoted so it can be checked.

## Money

About 5 cents. It runs beside test Z4 on cores and a recorder port Z4 does not use.
