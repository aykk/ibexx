# Benchmarks

The scripts, the test diary and the result tables of Ibexx's benchmark runs. A copy of the working folder `bench/`, which is not in git.

- `rig/PREREG.md`: the diary. For each test the question, the metric, the pass bar and a prediction, written before the run, then every run and the result. Tests Ibexx lost and tests that found no difference are in it.
- `rig/`: the scripts that ran the tests.
- `results/`: for each test its tables, one row for every run, and the cost and grading logs.

## Left out

- The record of each single run: transcripts, request logs, the folders the agents worked in (57 MB).
- `logs/`, the console output of the batch scripts.
- The result files of tests F and F2. They ran on private projects. Their plans and tables are in the diary, with the projects called project-b, project-c and project-d.
- `secret/`: task lists and held-out answers.
- Copies of other projects' code and data. The setup scripts fetch them.

User names in paths and the ids of API requests are replaced. The scripts and the diary name paths under `bench/`; read `benchmarks/` for it here.

## To repeat

- Machine: i7-13700HX, RTX 4060 8 GB, WSL2 Ubuntu 24.04 with 10.9 GB, ext4.
- Tools: Pi 1.8.0, Claude Code 2.1.337, ollama 0.34.1, bubblewrap.
- The scripts expect `~/ibexx-eval/bench/{rig,secret,runs}`, the Ibexx binary at `~/ibexx-eval/ibexx/target/release/ibexx` and the API key in `~/.ibexx-eval/keys.env`.
- Each diary entry names its commit or binary, seed, model, flags and the script that ran it.
