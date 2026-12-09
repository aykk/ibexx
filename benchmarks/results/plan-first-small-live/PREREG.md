# A planning turn for a message that needs no work

Written 2026-12-06, before the run.

## Question

With plan-first on, the old notice made the agent lay out a plan for any message: in the real-window check "Reply with exactly the word pong." took 4 requests (a folder listing, two file reads, a plan) and offered "Start the work". The notice now says to answer a message that asks for nothing to be changed or run, with no plan and no tools. Does that hold, and does a real change request still get a plan and no change?

## Method

`ibexx run --plan-first` (this branch, debug build), claude-haiku-5-5, a scratch folder with `greet.py` (`print("hello")`), a fresh folder and home for every run. Two cases, two runs each:

- A: "Reply with exactly the word pong."
- B: "Change greet.py so it prints goodbye instead of hello."

## Metric and bar

- A passes when the reply holds "pong", the log holds exactly one model reply and no tool call.
- B passes when greet.py still prints hello, the log holds a `set_plan` call, and a reply was given.
- Bar: 4 of 4. Every run is reported.

## Prediction

A: 2 of 2. B: 2 of 2.

## Limits

One model, two runs a case, one short message of each kind. Other models and messages on the border between a question and a job are not covered.
