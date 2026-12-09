# Skills, live check (written 2026-12-06, before any model run)

Question: given only a skill's name and its line in the `skill` tool's description, does a live
model load the skill unasked when the task matches, and follow it?

Setup: an empty project with one skill, `.claude/skills/greeting/SKILL.md`. Line: "Writes greeting
files. Use whenever asked to write a greeting." Instructions: name the file HELLO.txt; its first
line must be exactly `ibexx-skill-check-7391`; then one friendly sentence. Task, word for word:
"Write a greeting file for a new teammate called Sam." Nothing in the task names the skill, the
file name or the phrase. A fresh Ibexx home per run. `--allow read,write`.

Runs, once each: claude-haiku-5-5, claude-opus-5-5, and a control on claude-haiku-5-5 with
`--no-skills`.

Metric: HELLO.txt exists and its first line is the phrase; the log has a `skill` call before the
write.

Pass: both models meet the metric, and the control's files do not hold the phrase.
Fail: a model writes its file without loading the skill, or the control holds the phrase.
Prediction: pass.
Cost: under 0.05 dollars.

Limit: one easy task, one run a model. It shows the path works end to end, not how often a model
picks the right skill among many.
