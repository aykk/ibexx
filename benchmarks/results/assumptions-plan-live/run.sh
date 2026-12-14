#!/bin/bash
# the live check of open choices on the plan. usage: run.sh <arm OLD|NEW> <binary>
# one planning turn a run, on a fresh copy of a small project, through the recorder's port 8960
set -u
ARM="$1"; BIN="$2"
B=$HOME/ibexx-eval/bench; OUT=$B/runs/asm; REC=$B/runs/rl-rec; PORT=8960; MODEL=deepseek-v4.1-flash-fast
KEY=$(sed -n 's/^REFUSELESS_API_KEY=//p' "$HOME/.ibexx-eval/keys.env")
BINDIR=$(dirname "$BIN")
mkdir -p "$OUT"
project() {
  mkdir -p "$1/notes" "$1/tests"
  cat > "$1/notes/__init__.py" <<'PY'
PY
  cat > "$1/notes/store.py" <<'PY'
import json
from pathlib import Path


class NoteStore:
    """notes kept in one json file: a list of {id, title, body}."""

    def __init__(self, path):
        self.path = Path(path)

    def _load(self):
        if not self.path.exists():
            return []
        return json.loads(self.path.read_text())

    def _save(self, notes):
        self.path.write_text(json.dumps(notes, indent=2))

    def add(self, title, body):
        notes = self._load()
        note = {"id": max((n["id"] for n in notes), default=0) + 1, "title": title, "body": body}
        notes.append(note)
        self._save(notes)
        return note

    def list(self):
        return self._load()

    def get(self, note_id):
        return next((n for n in self._load() if n["id"] == note_id), None)
PY
  cat > "$1/notes/cli.py" <<'PY'
import argparse

from notes.store import NoteStore


def main(argv=None):
    parser = argparse.ArgumentParser(prog="notes")
    parser.add_argument("--file", default="notes.json")
    sub = parser.add_subparsers(dest="command", required=True)
    add = sub.add_parser("add")
    add.add_argument("title")
    add.add_argument("body")
    sub.add_parser("list")
    show = sub.add_parser("show")
    show.add_argument("id", type=int)
    args = parser.parse_args(argv)
    store = NoteStore(args.file)
    if args.command == "add":
        print(store.add(args.title, args.body)["id"])
    elif args.command == "list":
        for n in store.list():
            print(f"{n['id']}\t{n['title']}")
    elif args.command == "show":
        n = store.get(args.id)
        print(n["body"] if n else "no such note")


if __name__ == "__main__":
    main()
PY
  cat > "$1/tests/test_store.py" <<'PY'
from notes.store import NoteStore


def test_add_and_get(tmp_path):
    store = NoteStore(tmp_path / "n.json")
    note = store.add("a", "b")
    assert store.get(note["id"]) == note


def test_list_empty(tmp_path):
    assert NoteStore(tmp_path / "n.json").list() == []
PY
  printf '# notes\n\nA small note keeper. `python -m notes.cli add TITLE BODY`, `list`, `show ID`.\n' > "$1/README.md"
}
PROMPTS=("Add a way to export all notes to CSV." "Let notes have tags, and let the list command filter by tag." "Add deleting a note." "Add a search command.")
for k in 0 1 2 3; do
  for rep in 1 2 3; do
    RUN=$OUT/$ARM-p$((k + 1))-r$rep
    [ -f "$RUN/done" ] && continue
    rm -rf "$RUN"; mkdir -p "$RUN/home" "$RUN/ws"
    project "$RUN/ws"; cp -r "$RUN/ws" "$RUN/before"
    ID=asm.$ARM.p$((k + 1)).r$rep
    echo "$ID" > "$REC/current-$PORT"
    JAIL="bwrap --unshare-pid --die-with-parent --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/sbin /sbin --ro-bind /etc /etc --tmpfs /home --ro-bind $BINDIR $BINDIR --ro-bind /opt /opt --ro-bind /var /var --ro-bind /run /run --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --bind $RUN/ws /work --bind $RUN/home $RUN/home --chdir /work"
    START=$(date +%s)
    IBEXX_API_KEY="$KEY" IBEXX_HOME="$RUN/home" IBEXX_PROMPT="${PROMPTS[$k]}" taskset -c 18-23 $JAIL \
      timeout 300 sh -c "$BIN --workspace /work run \"\$IBEXX_PROMPT\" --plan-first --model $MODEL --base-url http://127.0.0.1:$PORT/v1 --consult-model $MODEL --allow read,write,irreversible --max-turns 60 --no-diagnostics" \
      > "$RUN/out.log" 2>&1 < /dev/null
    CODE=$?
    echo none > "$REC/current-$PORT"
    echo "$ARM p$((k + 1)) r$rep exit=$CODE wall=$(( $(date +%s) - START ))s changed=$(diff -rq "$RUN/before" "$RUN/ws" | grep -v '\.ibexx' | wc -l)"
    echo "$CODE" > "$RUN/done"
  done
done
