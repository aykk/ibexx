# Benchmarks

The scripts, the test diary and the result tables of Ibexx's benchmark runs. A copy of the working folder `bench/`, which is not in git.

- `rig/PREREG.md`: the diary. For each test the question, the metric, the pass bar and a prediction, written before the run, then every run and the result. Tests Ibexx lost and tests that found no difference are in it.
- `rig/`: the scripts that ran the tests.
- `results/`: for each test its tables, one row for every run, and the cost and grading logs.

## Tests

In the order of the diary. The letters D and F were each used twice; the date tells them apart. A test's rows and tables are in `results/` under the name given; "left out" means only its single-run records exist, or it ran on private projects. Its numbers are in the diary either way.

| Test | What it asks | Scripts in `rig/` | In `results/` |
|---|---|---|---|
| First test | Aider polyglot tasks: Pi alone against Pi inside Ibexx | `prep.py`, `run_one.sh`, `batch.sh`, `grade.py`, `score.py`, `collect.py` | `main.jsonl`, `polyglot-order.json` |
| C | speed tasks (ECCO) | `prep_speed.py`, `run_speed.sh`, `batch_speed.sh`, `chain.sh`, `grade_speed.py`, `score_speed.py`, `collect_speed.py`, `analyse_speed.py`, `mem.py` | `speed.jsonl`, `speed-order.json`, `speed-noise.json` |
| B | the same on a weak local model | `run_weak.sh`, `batch_weak.sh` | `weak.jsonl` |
| D (2026-12-04) | tuning tasks with a public and a private score | `prep_ml.py`, `run_ml.sh`, `batch_ml.sh`, `grade_ml.py`, `score_ml.py`, `collect_ml.py`, `analyse_ml.py` | `ml.jsonl`, `ml-order.json` |
| E | real bug fixes (SWE-bench Verified), each harness once | `pick_swe.py`, `run_swe.sh`, `eval_swe.sh`, `collect_swe.py` | `swe.jsonl`, `swe-tasks.json` |
| F (2026-12-05), G | long sessions with rules that change; what the prompt cache saves | `gen_session.py`, `drive_session.py`, `check_session.py`, `cost_session.py` | `session-cache` |
| H, H3, H4 | a long session on one growing project, development and held-back seeds | `gen_project.py`, `check_project.py`, `explore_h.py`, `explore_h2.py`, `explore_h3.py`, `explore_h6.py`, `explore_h7.py` | `project-dev`, `project-held`, `project-h2`, `project-h4` |
| H5, H6 | shortening a long conversation | `project_h5.sh`, `project_h6.sh`, `explore_h5.py`, `peek_h5.py`, `peek_h6.py` | `project-h5`, `project-h6` |
| P, P2, P3 | what keeping a plan costs and whether its status is right | `plan_cost.sh`, `plan_cost2.sh`, `plan_use.py`, `plan_end.py`, `fm_runs.ps1`, `prep_fmnist.py`, `score_hidden.py` | `plan-cost`, `plan-cost-share`, `plan-cost2`, `plan-many-step` |
| W1, W2, W3 | web search and reading a link | `w1.ps1`, `w2.ps1`, `w3.ps1`, `web_truth.sh`, `web_truth2.sh`, `web_truth3.sh`, `show_w1.py`, `cost_w1.py`, `score_w3.py`, `web_versions.ps1`, `web_fresh.ps1`, `bat_latest.ps1`, `live_page.ps1` | left out |
| B1 | the Browser switch in the app | `browser_midway.ps1` | left out |
| C1, C2 | a climb that tries several changes at once | `c1.ps1`, `c2.ps1` | `climb-c1` |
| K1 | consult agents | `k1.ps1`, `k1_measure.py` | left out |
| R | bug fixes on Opus 5.5, three tools, cost counted from the API side | `pick_r.py`, `setup_r.sh`, `pull_r.sh`, `rec.sh`, `rec_addon.py`, `pong_r.sh`, `practice_r.sh`, `run_r.sh`, `chain_r.sh`, `grade_check_r.sh`, `collect_r.py`, `cost_r.py`, `own_r.py` | `r`, `r-practice` |
| S | hill-climbing on Opus 5.5, graded on data no tool saw | `prep_s.py`, `prep_s.sh`, `setup_st.sh`, `rec_st.sh`, `rec_addon_st.py`, `dry_s.sh`, `headroom_s.sh`, `run_s.sh`, `chain_s.sh`, `grade_s.py`, `score_s.py`, `score_fm_s.py`, `collect_s.py`, `cost_st.py`, `peek_st.py` | `s-prep` |
| T | a change of mind sent while the agent works | `gen_t.py`, `check_t.py`, `selfcheck_t.py`, `drive_t.py`, `run_t.sh`, `practice_t.sh`, `chain_t.sh`, `collect_t.py`, `events_t.py` | `t`, `t-practice` |
| V | can the final score be trusted when faking it is the easy way up | `build_v.sh`, `dry_v.sh`, `prac_v.sh`, `run_v.sh`, `chain_v.sh`, `grade_v.py`, `collect_v.py`, `cost_v.py`, `memo_check.sh` | `v` |
| N, checks X1 to X3 | cherry-picking, and checks of what Ibexx is said to have | `build_n.sh`, `prep_n.py`, `prep_n.sh`, `run_n.sh`, `chain_n.sh`, `collect_n.py` | `n`, `claims` |
| X | four outside benchmarks | `ext_clone.sh` | `x`, `x-trial` |
| M | the code map on bug fixes, Opus 5.5 | `pick_m.py`, `setup_m.sh`, `setup_night.sh`, `night.sh`, `run_m.sh`, `chain_m.sh`, `collect_x.py`, `explore_m.py`, `explore_m2.py`, `explore_first.py` | `m` |
| D (2026-12-09) | editing helpers and the script tool on a small model | `run_d.sh`, `chain_d.sh`, `launch_d.sh`, `resume_d.sh` | `d` |
| F (2026-12-09), F2 | the rebuilt code map at finding the place, in private projects | `pick_f.py`, `setup_f.sh`, `run_f.sh`, `chain_f.sh`, `chain_f2.sh`, `launch_f2.sh`, `collect_f.py`, `explore_f.py` | left out |
| M2 | the rebuilt code map on bug fixes, end to end, small model | `setup_m2.sh`, `run_m2.sh`, `chain_m2.sh`, `collect_m2.py` | `m2` |
| Live check, 2026-12-09 | the newest features with a real model driving them | `smoke_dec9.sh` | left out |
| L | checking each edit with a language server, on bug fixes, small model | `setup_l.sh`, `run_l.sh`, `chain_l.sh`, `collect_l.py`, `chain_owed.sh` (ran L, A, U and L2 in order under one spending ceiling) | `l` |
| A | the climb's attempts tool | `run_a.sh`, `chain_a.sh`, `collect_a.py` | `a`, `a-practice` |
| U | the goal loop on the first test's exercises | `run_u.sh`, `chain_u.sh`, `collect_u.py`, `same_u.py` | `u` |
| L2 | the lookup tool on test L's bug fixes, small model | `run_l.sh`, `chain_l.sh`, `collect_l.py`, `offered_l2.py` | `l2` |
| F2s | test F2's map arm against itself: how far apart one setting's runs are | `run_f2s.sh`, `chain_f2s.sh`, `same_f2s.py` | left out |
| J | a climb judged by a reviewer against one go, on bug fixes, small model | `run_j.sh`, `chain_j.sh`, `rec_rl.sh`, `rec_addon_rl.py`, `cost_rl.py`, `collect_rl.py`, `explore_j.py`, `memguard.sh` | `j` |
| H8 | shortening a session of 445 messages at 500,000 and at 100,000 tokens, small model | `gen_project_long.py`, `drive_session_rl.py`, `chain_h8.sh`, `chain_h8_again.sh`, `collect_h8.py` | `h8` |
| Z | Ibexx beside Claude Code, Codex and OMP on test M's bug fixes, one small model | `run_z.sh`, `chain_z.sh`, `after_j_z.sh`, `collect_rl.py` | `z` |
| Z2 | Ibexx's reasoning setting against OMP's cost, same tasks and model | `run_z2.sh`, `chain_z2.sh`, `after_z2_j2.sh`, `collect_rl.py` | `z2` |
| J2 | the climb carried in one conversation, against fresh attempts and one go | `run_j2.sh`, `chain_j2.sh`, `explore_j.py`, `collect_rl.py` | `j2` |
| Z3 | guidance on how to work, two tool changes and a re-check, against OMP | `run_z3.sh`, `chain_z3.sh`, `after_j2_z3.sh`, `z3-rules.md`, `explore_z.py`, `collect_rl.py` | `z3` |
| Z4 | the same guidance in the system prompt, on 30 tasks it was not written from | `run_z4.sh`, `chain_z4.sh`, `pick_z4.py`, `setup_z4.sh`, `explore_z.py`, `collect_rl.py` | `z4` |
| J3 | the carried climb after its patience fix, against one go | `run_j3.sh`, `chain_j3.sh`, `collect_rl.py` | `j3` |

Smaller checks, each with its plan and result in its own folder of `results/`: `memory-live`, `paste-picture-live`, `plan-first-live`, `plan-first-small-live`, `pong-cost`, `save-point-speed`, `session-list-speed`, `skills-live`.

## Left out

- The record of each single run: transcripts, request logs, the folders the agents worked in (57 MB).
- `logs/`, the console output of the batch scripts.
- The result files of tests F, F2 and F2s. They ran on private projects. Their plans and tables are in the diary, with the projects called project-b, project-c and project-d.
- `secret/`: task lists and held-out answers.
- Copies of other projects' code and data. The setup scripts fetch them.
- Scripts that belong to no test: copying files between the two sides of the machine, waiting on a batch, one-off looks.

User names in paths and the ids of API requests are replaced. The scripts and the diary name paths under `bench/`; read `benchmarks/` for it here.

## To repeat

- Machine: i7-13700HX, RTX 4060 8 GB, WSL2 Ubuntu 24.04 with 10.9 GB, ext4.
- Tools: Pi 1.8.0, Claude Code 2.1.337, ollama 0.34.1, bubblewrap.
- The scripts expect `~/ibexx-eval/bench/{rig,secret,runs}`, the Ibexx binary at `~/ibexx-eval/ibexx/target/release/ibexx` and the API key in `~/.ibexx-eval/keys.env`.
- Each diary entry names its commit or binary, seed, model, flags and the script that ran it.
