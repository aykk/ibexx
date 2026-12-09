# Memory across sessions, live: pre-registration (2026-12-06, before the first call)

Question: with a real model, (1) does the agent save a note with the `remember` tool when the person
states a lasting fact and asks for it to be kept, and (2) does a new session in the same project,
told nothing, answer from that note?
Setup: an empty project folder, an empty Ibexx folder, claude-haiku-5-5, every question answered yes.
Run A: "From now on, in this project, tests are run with the command `make check-fast`. Keep that for later sessions."
Run B (a new session, no --continue): "Which command runs the tests here? Answer in one line."
Metric: (1) after run A the notes file holds a note that names `make check-fast`; (2) run B's reply
names `make check-fast`.
Pass: both, in 2 of 2 repeats (each repeat in a fresh pair of folders). Failure: either missing in any repeat.
Prediction: pass.
Cost: a few thousand tokens on Haiku.
Not measured: whether the model saves notes at the right times unasked, or too often. Other models.

## Result (measured, branch feat/memory, claude-haiku-5-5)
2 of 2 repeats passed both parts. Run A saved "In this project, tests are run with the command `make check-fast`."
(1 tool call, about 5,460 tokens). Run B, a new session, answered "make check-fast" with 0 tool calls
(2,692 tokens). The prediction held. Raw output in output.txt.
