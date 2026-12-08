"use client";

import { useEffect, useState } from "react";
import run from "@/demo/terminal.json";

// the command line, on an `ibexx climb` of the same project the desktop view's session works
// on: the command typed, then what the program printed, a line at a time, and again from the
// start. the run took 14 minutes; the lines come in seconds here, in the order and the words
// they came in then.
export function Terminal({ playing }: { playing: boolean }) {
  const [typed, setTyped] = useState(0);
  const [shown, setShown] = useState(0);

  useEffect(() => {
    if (!playing) return;
    let gone = false;
    const timers: ReturnType<typeof setTimeout>[] = [];
    const later = (ms: number) => new Promise<void>((done) => timers.push(setTimeout(done, ms)));
    (async () => {
      while (!gone) {
        setTyped(0);
        setShown(0);
        await later(700);
        // typed in pieces, fast enough not to be waited on
        for (let at = 0; at <= run.command.length && !gone; at += 6) {
          setTyped(at);
          await later(16);
        }
        setTyped(run.command.length);
        for (let line = 0; line < run.lines.length && !gone; line++) {
          await later(run.lines[line].wait);
          setShown(line + 1);
        }
        await later(7000);
      }
    })();
    return () => {
      gone = true;
      timers.forEach(clearTimeout);
    };
  }, [playing]);

  const done = typed >= run.command.length;
  return (
    <div className="terminal" aria-label="The Ibexx command line, on the same climb">
      <div className="terminal-bar">
        <i />
        <i />
        <i />
        <span>{run.folder}</span>
      </div>
      <pre className="terminal-body">
        <span className="prompt">~/{run.folder} $ </span>
        {run.command.slice(0, typed)}
        {!done && <span className="caret" />}
        {done && "\n"}
        {run.lines.slice(0, shown).map((line, index) => (
          <span key={index} className={/^\s+\d+\s+rejected/.test(line.text) ? "dim" : /^\s+\d+\s+kept/.test(line.text) ? "kept" : ""}>
            {line.text + "\n"}
          </span>
        ))}
        {done && shown === run.lines.length && (
          <>
            <span className="prompt">~/{run.folder} $ </span>
            <span className="caret" />
          </>
        )}
      </pre>
    </div>
  );
}
