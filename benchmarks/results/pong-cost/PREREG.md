# What one small message costs in three harnesses

Written 2026-12-06, before the run. Asked by the owner: "how much would this same task cost claude on claude code or claude on pi".

## Question

How many tokens does the message "Reply with exactly the word pong." take in Claude Code, in Pi and in Ibexx, on the same model?

## Method

- Same machine (WSL, Ubuntu 24.04), same model `claude-haiku-5-5`, same API key, the same scratch folder (`greet.py`, `notes.txt`), a new session for every run, each tool with its own defaults and nothing switched off.
- Claude Code: `claude -p ... --model claude-haiku-5-5 --output-format json`, numbers from its own `usage` and `total_cost_usd`.
- Pi: `pi -p --no-session --provider anthropic --model claude-haiku-5-5 --mode json`, numbers from its own usage report.
- Ibexx: `ibexx run ... --provider anthropic --model claude-haiku-5-5` (this branch, Linux debug build), numbers from its event log.
- Three runs each, one after the other. The first run of a tool may write its cache and the later ones read it; all three are reported.

## Metric

Per run: tokens read in all (new, written to cache, read from cache), tokens written, and the number of model requests. Cost as each tool reports it, where it does.

## Bar

None: this is a measurement, not a test of a claim.

## Prediction

Ibexx about 2.6k read. Pi 2k to 5k. Claude Code 15k to 30k. Output under 20 tokens everywhere.

## Limits

One message of the smallest kind, one model, three runs. It measures the fixed part each tool sends with every request, and says nothing about how the tools compare on real work (measured before, on bug fixes: Ibexx 50k tokens a task, Pi 54k, Claude Code 228k).
