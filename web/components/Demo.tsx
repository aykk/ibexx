"use client";

import { useEffect, useRef, useState } from "react";
import session from "@/demo/figures.json";
import climbRun from "@/demo/terminal.json";
import { Terminal } from "./Terminal";

// the app's own page, 1280 by 860 as its window opens, playing a recorded session. it is drawn
// at its real size and scaled to the room there is, so nothing in it is laid out anew.
const WIDE = 1280;
// where the app's page is. a host that serves plain files gives a folder's own page at the
// folder's address and, on Vercel, a 404 at /demo/index.html. the dev server knows no folder
// pages and serves the file only by its full name.
const PAGE = process.env.NODE_ENV === "development" ? "/demo/index.html" : "/demo/";
const HIGH = 860;

const MODELS: Record<string, string> = {
  "claude-haiku-5-5": "Haiku 5.5",
  "claude-sonnet-5-5": "Sonnet 5.5",
  "claude-opus-5-5": "Opus 5.5",
  "claude-fable-5-2": "Fable 5.2",
};

// the parts of the session the app plays, one after another and then again. the one under way
// is marked above it.
const SHOWS = [
  { id: "watch", name: "Watch it climb", line: "A real session" },
  { id: "steer", name: "Steer it mid-task", line: "Type while it works" },
  { id: "changes", name: "See every change", line: "Every changed file, line by line" },
  { id: "undo", name: "Revert to any point", line: "A save point before every change" },
];

// 0.8573 is shown as 85.7%: the scorer prints a share of the images, and a person reads a percentage
const percent = (share: number) => `${(share * 100).toFixed(1)}%`;

export function Demo() {
  const room = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const loaded = useRef(false);
  const seen = useRef(false);
  const begun = useRef(false);
  const [scale, setScale] = useState(1);
  const [live, setLive] = useState(false);
  const [showing, setShowing] = useState("watch");
  // the app in its window, or the command line on a climb of the same project
  const [view, setView] = useState<"desktop" | "terminal">("desktop");
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    const tell = (what: string) => frame.current?.contentWindow?.postMessage({ ibexxShow: what }, "*");
    // the session starts to play once the app has loaded and is in view, so it is seen from
    // its first step
    const begin = () => {
      if (!loaded.current || !seen.current || begun.current) return;
      begun.current = true;
      tell("watch");
    };
    const fit = () => {
      const width = room.current?.clientWidth || WIDE;
      // below this the app's page cannot be read, and a picture of it stands in
      setLive(width >= 700);
      setScale(Math.min(1, width / WIDE));
    };
    fit();
    const size = new ResizeObserver(fit);
    const view = new IntersectionObserver(
      ([entry]) => {
        seen.current = entry.isIntersecting;
        setVisible(entry.isIntersecting);
        begin();
      },
      { threshold: 0.45 },
    );
    if (room.current) {
      size.observe(room.current);
      view.observe(room.current);
    }
    const ready = (event: MessageEvent) => {
      if (event.data && event.data.ibexxDemo === "ready") {
        loaded.current = true;
        // a window made narrow and wide again loads the app anew: it is started again too
        begun.current = false;
        begin();
      }
      // the app has moved on to another part by itself: the buttons follow it
      if (event.data && event.data.ibexxDemo === "showing" && SHOWS.some((one) => one.id === event.data.show)) setShowing(event.data.show);
    };
    window.addEventListener("message", ready);
    return () => {
      size.disconnect();
      view.disconnect();
      window.removeEventListener("message", ready);
    };
  }, []);

  // the figures of what is on show: the app's session, or the climb the command line ran
  const figures = view === "terminal" ? climbRun.figures : session;
  const shown = figures.shown;
  const scores = figures.scores;
  const now = SHOWS.find((one) => one.id === showing) || SHOWS[0];
  return (
    <section className="demo" id="demo" aria-label="The app, playing a recorded session">
      {live && (
        <div className="shows">
          <div className="tabs" role="tablist" aria-label="Where it runs">
            <button role="tab" aria-selected={view === "desktop"} onClick={() => setView("desktop")}>
              Desktop
            </button>
            <button role="tab" aria-selected={view === "terminal"} onClick={() => setView("terminal")}>
              Terminal
            </button>
          </div>
          {view === "desktop" ? (
            <>
              <ol className="beats" aria-label="The parts it plays, in turn">
                {SHOWS.map((one) => (
                  <li key={one.id} className={showing === one.id ? "now" : ""}>
                    {one.name}
                  </li>
                ))}
              </ol>
              <span className="line">{now.line}</span>
            </>
          ) : (
            <span className="line">
              <code>ibexx climb</code> on the same project, eight tries
            </span>
          )}
        </div>
      )}
      <div className="demo-room" ref={room}>
        {live ? (
          <div className="demo-window" style={{ height: HIGH * scale }}>
            {/* kept running out of sight, so it goes on where it was when it is shown again */}
            <iframe
              ref={frame}
              src={PAGE}
              title="The Ibexx desktop app, playing a recorded session"
              width={WIDE}
              height={HIGH}
              style={{ transform: `scale(${scale})`, visibility: view === "desktop" ? "visible" : "hidden" }}
            />
            {view === "terminal" && (
              <div className="terminal-room" style={{ width: WIDE, height: HIGH, transform: `scale(${scale})` }}>
                <Terminal playing={visible} />
              </div>
            )}
          </div>
        ) : (
          <div className="demo-picture" tabIndex={0}>
            <img src="/session.png" alt="The Ibexx desktop app after a session on Fashion-MNIST: a table of eight tries, three kept, with the plan, the time, the tokens and the cost beside it" width={2560} height={1720} />
          </div>
        )}
      </div>
      {/* what the session did, then what it took: the first two are measured outside the app */}
      <dl className="figures">
        <div className="lead">
          <dt>Accuracy</dt>
          <dd>
            {percent(scores.start.dev)} <i aria-label="to">&rarr;</i> {percent(scores.end.dev)}
          </dd>
        </div>
        <div className="lead held">
          <dt>Hidden test</dt>
          <dd>
            {percent(scores.start.hidden)} <i aria-label="to">&rarr;</i> {percent(scores.end.hidden)}
          </dd>
        </div>
        <div>
          <dt>Tries kept</dt>
          <dd>
            {figures.tries.kept} of {figures.tries.all}
          </dd>
        </div>
        <div>
          <dt>Model</dt>
          <dd>{MODELS[figures.model] || figures.model}</dd>
        </div>
        <div>
          <dt>Time</dt>
          <dd>{shown.time}</dd>
        </div>
        <div>
          <dt>Tokens</dt>
          <dd>{shown.tokens}</dd>
        </div>
        <div>
          <dt>Cost</dt>
          <dd>{shown.cost}</dd>
        </div>
      </dl>
    </section>
  );
}
