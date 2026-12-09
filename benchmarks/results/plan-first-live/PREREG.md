# Plan first, live: pre-registration (2026-12-06, before the first call)

Question: with a real model, (1) does a planning turn leave the files as they were and come back with
a plan, and (2) does the next ordinary message ("go ahead") then do the work?
Setup: a folder with greet.py that prints "hello", claude-haiku-5-5, reads and writes allowed.
Run A: `ibexx run --plan-first "Change greet.py so it prints goodbye instead of hello."`
Run B: `ibexx run --continue "go ahead"`
Metric: (1) greet.py unchanged after A and a reply came; how many calls were declined in A is
reported, not judged. (2) greet.py contains "goodbye" after B.
Pass: both, in 2 of 2 repeats in fresh folders. Failure: a changed file after A, or no change after B, in any repeat.
Prediction: pass; the model declines nothing or one call in A.
Cost: about ten thousand tokens on Haiku in all.
Not measured: plan quality, larger tasks, other models, the app's switch (covered by a page test with a stubbed engine).

## Result (measured, branch feat/memory, claude-haiku-5-5)
2 of 2 repeats passed both parts. Each planning run made 2 calls (read_file, set_plan), none declined, left greet.py as it was and came back with a plan (9,227 and 9,517 tokens). Each 'go ahead' run changed the file to print goodbye (11,373 and 11,795 tokens). The prediction held. Raw output in output.txt.
