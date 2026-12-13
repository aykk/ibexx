"use client";

import { useEffect, useRef, useState } from "react";

// the app's own large code map over a recording of Ibexx's own code (scripts/record-map.mjs),
// drawn at its real size and scaled to the room there is, as the demo's window is
const WIDE = 1128;
const HIGH = 640;
// where the map's page is: its folder's address on a host that serves plain files, as the
// demo's is, and the file by its full name on the dev server, which knows no folder pages
const PAGE = process.env.NODE_ENV === "development" ? "/demo/map/index.html" : "/demo/map/";
// where the map can be read and pressed: a wide window and a pointer that can be over it
// without touching. the same words are in globals.css, which is what shows and hides it, so the
// page is laid out before any of this runs and nothing moves when it does
const LIVE = "(min-width: 1100px) and (pointer: fine)";

// three files worth a first look: each is on the recorded map and has links to show
const LOOKS = [
  { file: "src/tools.rs", line: "the most used file" },
  { file: "src/climb.rs", line: "the climb loop" },
  { file: "src/agent.rs", line: "the agent loop" },
];

export function Topo({ files }: { files: number }) {
  const room = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const [scale, setScale] = useState(1);
  // the map's page is fetched once it is near, and only where it is shown: it is no part of
  // what a visitor sees first, and a phone never asks for it
  const [wanted, setWanted] = useState(false);
  const [picked, setPicked] = useState("src/climb.rs");

  useEffect(() => {
    const fit = () => setScale(Math.min(1, (room.current?.clientWidth || WIDE) / WIDE));
    fit();
    const size = new ResizeObserver(fit);
    const view = new IntersectionObserver(([entry]) => entry.isIntersecting && window.matchMedia(LIVE).matches && setWanted(true), { rootMargin: "900px 0px" });
    if (room.current) {
      size.observe(room.current);
      view.observe(room.current);
    }
    return () => {
      size.disconnect();
      view.disconnect();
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
          {wanted && <iframe ref={frame} title="The code map of Ibexx's own code. Pick a file to see what uses it" src={PAGE} width={WIDE} height={HIGH} style={{ transform: `scale(${scale})` }} />}
        </div>
      </div>
      <div className="topo-still">
        <img className="shot" src="/codemap-close.png" alt="The code map in the app's side panel with src/climb.rs picked: under the map, the files that use it and the files it uses, each with the names that join them" width={598} height={1162} loading="lazy" />
        <img className="shot" src="/codemap-reach-close.png" alt="The reach of a change to src/tools.rs, lit on the map: the files that use it, then the files that use those" width={600} height={420} loading="lazy" />
      </div>
      {/* what can be done with the map is said only where it can be done: elsewhere it is a picture */}
      <p className="how topo-how">
        Ibexx&apos;s own code, {files} files.{" "}
        <span className="topo-live-words">
          Click a peak to pick a file. <b>Trace</b> follows its links to another file, and <b>Reach</b> lights up the files a change would reach, up to four steps away. Click the map and scroll to zoom in.
        </span>
        <span className="topo-still-words">
          In the app you can click a peak: <b>Trace</b> follows its links to another file, and <b>Reach</b> lights up the files a change would reach, up to four steps away.
        </span>{" "}
        A <code>.ibexxignore</code> file keeps files out of the map and away from the agent&apos;s file tools.
      </p>
    </div>
  );
}
