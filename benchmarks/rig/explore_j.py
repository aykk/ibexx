"""test J, exploratory: every attempt of the climbs that kept a later attempt, graded like a run.
usage: python3 -I explore_j.py build <runs/j> <tasks.json> <runs/j-attempts>
       python3 -I explore_j.py table <runs/j> <runs/j-attempts>

a climb's save points hold the files of each attempt. run_j.sh keeps them only for a climb that
kept a later attempt than its first, so these are the climbs this can look at, and no others.

build: a fresh checkout from the task's image, committed as run_j.sh commits it. for each attempt
the files that differ from the climb's starting save point are written over it and the diff is
taken the way run_j.sh takes a run's. each attempt becomes a folder eval_swe.sh can grade
(arm A1, A2 or A3). the check of the method: the last kept attempt, rebuilt, is the run's own
patch.diff, byte for byte.
table: after `eval_swe.sh j-attempts 4`, what each attempt was graded beside the reviewer's word.
"""
import json
import shutil
import subprocess
import sys
import zlib
from collections import Counter
from pathlib import Path

GIT = ["git", "-c", "user.name=rig", "-c", "user.email=rig@localhost"]


def stored(store, digest):
    """the content a save point names: as it is, or raw deflate under a .z name (src/snapshot.rs)."""
    plain = store / "objects" / digest[:2] / digest[2:]
    if plain.is_file():
        return plain.read_bytes()
    return zlib.decompress((store / "objects" / digest[:2] / (digest[2:] + ".z")).read_bytes(), -15)


def climbs(root):
    for run in sorted(root.glob("JUDGE-*")):
        stores = [p for p in run.glob("ibexx-home/projects/*/store") if (p / "snapshots").is_dir() and any((p / "snapshots").iterdir())]
        if len(stores) == 1:
            yield run, stores[0]


def build(root, tasks, out):
    image = {t["instance_id"]: t["image"] for t in json.loads(tasks.read_text())}
    out.mkdir(parents=True, exist_ok=True)
    log = []
    for run, store in climbs(root):
        meta = json.loads((run / "meta.json").read_text())
        attempts = [a for a in json.loads((run / "attempts.json").read_text()) if a.get("snapshot")]
        named = {a["snapshot"] for a in attempts}
        starts = [p.stem for p in (store / "snapshots").glob("*.json") if p.stem not in named]
        row = {"run": run.name, "task": meta["task"], "rep": meta["rep"], "attempts": len(attempts)}
        if len(starts) != 1:
            # no way to tell which save point the climb began from
            row["skipped"] = f"{len(starts)} save points no attempt names"
            log.append(row)
            continue
        start = json.loads((store / "snapshots" / f"{starts[0]}.json").read_text())["files"]
        work = out / "_work" / run.name
        shutil.rmtree(work, ignore_errors=True)
        work.mkdir(parents=True)
        tree = work / "testbed"
        made = subprocess.run(["docker", "create", image[meta["task"]]], capture_output=True, text=True).stdout.strip()
        subprocess.run(["docker", "cp", "-q", f"{made}:/testbed", str(tree)], check=True)
        subprocess.run(["docker", "rm", made], capture_output=True)
        subprocess.run(GIT + ["-C", str(tree), "add", "-A"], capture_output=True)
        subprocess.run(GIT + ["-C", str(tree), "commit", "-q", "--allow-empty", "-m", "start of the run"], capture_output=True)
        kept = [a["attempt"] for a in attempts if a.get("verdict") == "kept"]
        for a in attempts:
            subprocess.run(GIT + ["-C", str(tree), "reset", "-q", "--hard", "HEAD"], capture_output=True)
            subprocess.run(GIT + ["-C", str(tree), "clean", "-qfdx"], capture_output=True)
            files = json.loads((store / "snapshots" / f"{a['snapshot']}.json").read_text())["files"]
            for path, entry in files.items():
                parts = Path(path).parts
                # a save point's paths are inside the folder; anything else is not written
                if Path(path).is_absolute() or ".." in parts or parts[0] in (".git", ".ibexx"):
                    continue
                if start.get(path, {}).get("hash") == entry["hash"]:
                    continue
                dest = tree / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                if dest.is_symlink():
                    dest.unlink()
                dest.write_bytes(stored(store, entry["hash"]))
                dest.chmod(entry.get("mode") or (0o755 if entry.get("exec") else 0o644))
            for path in start:
                if path not in files and (tree / path).is_file() and Path(path).parts[0] not in (".git", ".ibexx"):
                    (tree / path).unlink()
            subprocess.run(GIT + ["-C", str(tree), "add", "-A", "--", ".", ":!.ibexx"], capture_output=True)
            patch = subprocess.run(GIT + ["-C", str(tree), "diff", "--cached", "HEAD"], capture_output=True).stdout
            n = a["attempt"]
            folder = out / f"A{n}-{meta['task']}-r{meta['rep']}"
            folder.mkdir(exist_ok=True)
            (folder / "patch.diff").write_bytes(patch)
            (folder / "meta.json").write_text(json.dumps({
                "phase": out.name, "arm": f"A{n}", "task": meta["task"], "rep": meta["rep"], "attempt": n,
                "verdict": a.get("verdict"), "patch_bytes": len(patch), "from": run.name,
                "last_kept": bool(kept) and n == kept[-1]}))
            if kept and n == kept[-1]:
                row["last_kept"] = n
                row["same_as_the_run"] = patch == (run / "patch.diff").read_bytes()
            row[f"a{n}"] = f"{a.get('verdict')} {len(patch)}b"
        shutil.rmtree(work, ignore_errors=True)
        log.append(row)
        print(json.dumps(row), flush=True)
    (out / "_build.json").write_text(json.dumps(log, indent=1))
    same = [r.get("same_as_the_run") for r in log if "same_as_the_run" in r]
    print(f"climbs with save points: {len(log)}; rebuilt: {len(same)}; the last kept attempt is the run's own patch in {sum(same)} of {len(same)}")


def graded(root, phase, name, task):
    report = root / "_eval" / "logs" / "run_evaluation" / f"{phase}-{name}" / name / task / "report.json"
    if not report.exists():
        return None
    return bool(json.loads(report.read_text()).get(task, {}).get("resolved"))


def table(root, out):
    final = {}
    for line in (root / "results.jsonl").read_text().splitlines():
        r = json.loads(line)
        if r["arm"] == "JUDGE":
            final[(r["task"], r["rep"])] = r["resolved"]
    rows = {}
    for folder in sorted(p for p in out.iterdir() if (p / "meta.json").exists()):
        m = json.loads((folder / "meta.json").read_text())
        if m["patch_bytes"] == 0:
            m["resolved"] = False  # nothing to grade
        elif m["last_kept"] and (folder / "patch.diff").read_bytes() == (root / m["from"] / "patch.diff").read_bytes():
            m["resolved"] = final[(m["task"], m["rep"])]  # the run's own patch: graded with the run
        else:
            m["resolved"] = graded(out, out.name, f"{m['arm']}-r{m['rep']}", m["task"])
        rows.setdefault((m["task"], m["rep"]), {})[m["attempt"]] = m
    # the last kept attempt is the run's own patch, so eval_swe.sh graded the same bytes a second time
    twice = [(final[(m["task"], m["rep"])], graded(out, out.name, f"{m['arm']}-r{m['rep']}", m["task"]))
             for attempts in rows.values() for m in attempts.values() if m["last_kept"] and m["patch_bytes"]]
    twice = [(a, b) for a, b in twice if b is not None]
    print(f"the same patch graded twice: the same answer in {sum(a == b for a, b in twice)} of {len(twice)}")
    by_verdict = Counter()
    first_vs_final = Counter()
    kept_step = Counter()
    print(f"{'task':34} rep  " + "  ".join(f"attempt {n}: verdict, graded" for n in (1, 2, 3)) + "   the climb's end")
    for (task, rep), attempts in sorted(rows.items()):
        cells = []
        held = None  # what the climb held before this attempt: None is the starting version
        for n in sorted(attempts):
            m = attempts[n]
            cells.append(f"{m['verdict']:9} {'not graded' if m['resolved'] is None else 'resolved' if m['resolved'] else 'not'}")
            by_verdict[(m["verdict"], m["resolved"])] += 1
            if m["verdict"] == "kept":
                before = False if held is None else attempts[held]["resolved"]
                if held is not None:
                    kept_step[(before, m["resolved"])] += 1
                held = n
        end = final[(task, rep)]
        first_vs_final[(attempts[1]["resolved"], end)] += 1
        print(f"{task:34} {rep:<4} " + "  ".join(f"{c:28}" for c in cells) + f"   {'resolved' if end else 'not'}")
    print()
    print("by the reviewer's word (verdict, graded resolved): " + ", ".join(f"{v} {'not graded' if r is None else 'resolved' if r else 'not'}: {n}" for (v, r), n in sorted(by_verdict.items(), key=str)))
    print("attempt 1's version against the climb's end (attempt 1 resolved, end resolved): " + ", ".join(f"{a} {b}: {n}" for (a, b), n in sorted(first_vs_final.items(), key=str)))
    print("a kept attempt that took the place of an earlier kept one (before resolved, after resolved): " + ", ".join(f"{a} {b}: {n}" for (a, b), n in sorted(kept_step.items(), key=str)))


if __name__ == "__main__":
    what, root = sys.argv[1], Path(sys.argv[2])
    if what == "build":
        build(root, Path(sys.argv[3]), Path(sys.argv[4]))
    else:
        table(root, Path(sys.argv[3]))
