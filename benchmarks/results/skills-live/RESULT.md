# Skills, live check: result (2026-12-06, branch feat/skills, debug build)

Passed, as predicted. Three runs of three, none left out.

| run | model | loaded the skill | file written | first line |
| --- | --- | --- | --- | --- |
| haiku | claude-haiku-5-5 | yes, before the write | HELLO.txt | ibexx-skill-check-7391 |
| opus | claude-opus-5-5 | yes, before the write | HELLO.txt | ibexx-skill-check-7391 |
| control, `--no-skills` | claude-haiku-5-5 | no such tool | greeting-sam.md | # Welcome, Sam! |

First request: 3,025 tokens with the tool and one skill listed (haiku), 2,668 without (control):
the tool and one line of a skill cost about 360 tokens a request, read from cache after the first.

Command: `bench/demo-rig/skills-live.ps1 <ibexx exe>`. Outputs were in the session scratchpad
(`skills-live/<run>/`), not kept.
