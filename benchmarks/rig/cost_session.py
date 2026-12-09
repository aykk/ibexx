"""what an ibexx long session used and what that costs at list price.

usage: python3 -I cost_session.py <run dir> [<run dir> ...]
reads every model reply in the session's event log. a reply's prompt is split into the part read from
the prompt cache, the part written to it and the rest; a log from before the cache has only the total,
which then all counts as the rest.

prices are list prices for claude-haiku-5-5, taken from Anthropic's published table, per million tokens:
prompt 0.10, cache read 0.01, cache write kept five minutes 0.125, output 0.50, and five times each of
these for a request whose prompt is over 100,000 tokens. this is tokens times list price, not a bill.
"""
import glob
import json
import sys
from pathlib import Path

PROMPT, READ, WRITE, OUTPUT = 0.10, 0.01, 0.125, 0.50
LONG = 100_000


def cost(run):
    logs = sorted(glob.glob(str(run / "ws/.ibexx/sessions/*/events.jsonl")))
    n = prompt = read = written = output = long = summaries = 0
    dollars = uncached_dollars = 0.0
    biggest = 0
    for path in logs:
        for line in open(path, encoding="utf-8"):
            e = json.loads(line)
            e = e.get("event", e)
            # a summary of the older turns is a request too. logs from before its usage was kept
            # in full have only a total, which cannot be priced and is left out.
            if e.get("type") == "compacted" and "usage" in e:
                summaries += 1
            elif e.get("type") != "model_response":
                continue
            u = e["usage"]
            p, r, w, o = u["input_tokens"], u.get("cache_read_tokens", 0), u.get("cache_write_tokens", 0), u["output_tokens"]
            rate = 5 if p > LONG else 1
            n += 1
            long += p > LONG
            prompt += p
            read += r
            written += w
            output += o
            biggest = max(biggest, p)
            dollars += rate * ((p - r - w) * PROMPT + r * READ + w * WRITE + o * OUTPUT) / 1e6
            uncached_dollars += rate * (p * PROMPT + o * OUTPUT) / 1e6
    share = 100 * read / prompt if prompt else 0.0
    print(f"{run.name:12} replies {n:>4} | prompt {prompt:>10,} tokens, {share:5.1f}% read from cache, {written:>9,} written | output {output:>8,} | "
          f"largest prompt {biggest:>7,}, {long} over 100k | {summaries} summaries counted in | list price ${dollars:6.3f} (same tokens with no cache: ${uncached_dollars:6.3f})")
    return dict(run=run.name, replies=n, prompt=prompt, cache_read=read, cache_written=written, output=output,
                largest_prompt=biggest, over_100k=long, dollars=round(dollars, 4), dollars_if_uncached=round(uncached_dollars, 4))


rows = [cost(Path(a)) for a in sys.argv[1:]]
print(json.dumps(rows))
