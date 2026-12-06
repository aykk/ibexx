"use client";

import { useEffect, useRef, useState } from "react";
import figures from "@/demo/figures.json";

// the app's own page, 1280 by 860 as its window opens, replaying a recorded session. it is
// drawn at its real size and scaled to the room there is, so nothing in it is laid out anew.
const WIDE = 1280;
const HIGH = 860;

const MODELS: Record<string, string> = {
  "claude-haiku-5-5": "Haiku 5.5",
  "claude-sonnet-5-5": "Sonnet 5.5",
  "claude-opus-5-5": "Opus 5.5",
  "claude-fable-5-2": "Fable 5.2",
};

export function Demo() {
  const room = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const [scale, setScale] = useState(1);
  const [live, setLive] = useState(false);
  const [showing, setShowing] = useState("conversation");

  useEffect(() => {
    const fit = () => {
      const width = room.current?.clientWidth || WIDE;
      // below this the app's page cannot be read, and a picture of it stands in
      setLive(width >= 700);
      setScale(Math.min(1, width / WIDE));
    };
    fit();
    const watch = new ResizeObserver(fit);
    if (room.current) watch.observe(room.current);
    return () => watch.disconnect();
  }, []);

  const show = (what: string) => {
    setShowing(what);
    frame.current?.contentWindow?.postMessage({ ibexxShow: what }, "*");
  };

  const shown = figures.shown;
  return (
    <section className="demo" aria-label="A recorded session">
      <div className="demo-room" ref={room}>
        {live ? (
          <div className="demo-window" style={{ height: HIGH * scale }}>
            <iframe
              ref={frame}
              src="/demo/index.html"
              title="The Ibexx desktop app, replaying a recorded session"
              width={WIDE}
              height={HIGH}
              style={{ transform: `scale(${scale})` }}
            />
          </div>
        ) : (
          <>
            <div className="demo-picture" tabIndex={0}>
              <img src="/session.png" alt="The Ibexx desktop app after a session: the task, 22 tool calls, the changed files and the save points" width={2560} height={1720} />
            </div>
            <p className="swipe">Move the picture sideways to see the rest of the window.</p>
          </>
        )}
      </div>
      <div className="demo-foot">
        <p>
          {live ? "This is the app itself, replaying a real session from its log. Click around in it." : "A real session, as the app showed it."}{" "}
          The task: <q>{figures.task}</q>
        </p>
        <dl className="figures">
          <div>
            <dt>Model</dt>
            <dd>{MODELS[figures.model] || figures.model}</dd>
          </div>
          <div>
            <dt>Working time</dt>
            <dd>{shown.time}</dd>
          </div>
          <div>
            <dt>Tool calls</dt>
            <dd>{figures.tools}</dd>
          </div>
          <div>
            <dt>Tokens</dt>
            <dd>{shown.tokens}</dd>
          </div>
          <div>
            <dt>From cache</dt>
            <dd>{shown.cache}</dd>
          </div>
          <div>
            <dt>Cost</dt>
            <dd>{shown.cost}</dd>
          </div>
        </dl>
        {live && (
          <div className="demo-show">
            <span>Show</span>
            <button aria-pressed={showing === "conversation"} onClick={() => show("conversation")}>
              The conversation
            </button>
            {figures.files.map((file) => (
              <button key={file} aria-pressed={showing === file} onClick={() => show(file)}>
                What changed in <code>{file}</code>
              </button>
            ))}
          </div>
        )}
      </div>
    </section>
  );
}
