"use client";

import { useEffect, useRef, useState } from "react";

// the app's own large map over a recording of Ibexx's own code (scripts/record-map.mjs). it is
// laid out at the width there is, as the app's window would be, and below LEAST laid out at LEAST
// and scaled down, so its words stay a size that can be read
const WIDE = 1128;
const HIGH = 640;
const LEAST = 860;
// where the map's page is: its folder's address on a host that serves plain files, as the
// demo's is, and the file by its full name on the dev server, which knows no folder pages
const PAGE = process.env.NODE_ENV === "development" ? "/demo/map/index.html" : "/demo/map/";
// where the map can be read and pressed: a window wide enough and a pointer that can be over it
// without touching (on a touch screen the map would take the finger that scrolls the page). the
// same words are in globals.css, which is what shows and hides it, so the page is laid out
// before any of this runs and nothing moves when it does
const LIVE = "(min-width: 820px) and (pointer: fine)";

// three files worth a first look: each is on the recorded map and has links to show
const LOOKS = [
  { file: "src/tools.rs", line: "the most used file" },
  { file: "src/climb.rs", line: "the climb loop" },
  { file: "src/agent.rs", line: "the agent loop" },
];

export function Topo() {
  const room = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const [size, setSize] = useState({ wide: WIDE, high: HIGH, scale: 1 });
  // the map's page is fetched once it is near, and only where it is shown: it is no part of
  // what a visitor sees first, and a phone never asks for it
  const [wanted, setWanted] = useState(false);
  const [picked, setPicked] = useState("src/climb.rs");

  useEffect(() => {
    const fit = () => {
      const there = room.current?.clientWidth || WIDE;
      const wide = Math.max(there, LEAST);
      const scale = there / wide;
      // the frame keeps the shape it has in the app, and the page in it fills the frame
      setSize({ wide, high: Math.round((there * HIGH) / WIDE / scale), scale });
    };
    fit();
    const live = window.matchMedia(LIVE);
    let near = false;
    const want = () => near && live.matches && setWanted(true);
    const size = new ResizeObserver(fit);
    const view = new IntersectionObserver(
      ([entry]) => {
        near = entry.isIntersecting;
        want();
      },
      { rootMargin: "900px 0px" },
    );
    // a window made wider, past where the map is shown, is asked for it then
    live.addEventListener("change", want);
    if (room.current) {
      size.observe(room.current);
      view.observe(room.current);
    }
    return () => {
      size.disconnect();
      view.disconnect();
      live.removeEventListener("change", want);
    };
  }, []);

  const show = (file: string) => {
    setPicked(file);
    frame.current?.contentWindow?.postMessage({ ibexxMap: { pick: file } }, "*");
  };

  return (
    <div className="topo" ref={room}>
      <div className="topo-live">
        <div className="topo-looks" role="group" aria-label="Files to start from">
          <span>Start with</span>
          {LOOKS.map((look) => (
            <button key={look.file} type="button" aria-pressed={picked === look.file} onClick={() => show(look.file)} title={look.line}>
              {look.file}
            </button>
          ))}
        </div>
        <div className="topo-frame">
          {wanted && <iframe ref={frame} title="The code map of Ibexx's own code. Pick a file to see what uses it" src={PAGE} width={size.wide} height={size.high} style={{ transform: `scale(${size.scale})` }} />}
        </div>
      </div>
      {/* where the map is not shown, a picture of it as it opens, moved sideways where it is
          wider than the room; on a phone the side panel's map, which is as tall as a phone */}
      <div className="topo-still" tabIndex={0}>
        <picture>
          <source media="(max-width: 480px)" srcSet="/codemap-panel.png" width={545} height={1348} />
          <img src="/codemap.png" alt="The code map of Ibexx's own code with src/climb.rs picked: the files that use it and the files it uses, joined by lines, and beside the map the same files listed with the names that join them" width={2256} height={1280} loading="lazy" />
        </picture>
      </div>
    </div>
  );
}
