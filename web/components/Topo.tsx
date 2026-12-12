"use client";

import { useEffect, useRef, useState } from "react";

// the app's own large code map over a recording of Ibexx's own code (scripts/record-map.mjs),
// drawn at its real size and scaled to the room there is, as the demo's window is
const WIDE = 1128;
const HIGH = 640;
const PAGE = "/demo/map.html";

// three files worth a first look: each is on the recorded map
const LOOKS = [
  { file: "src/tools.rs", line: "the most used file" },
  { file: "src/climb.rs", line: "the climb loop" },
  { file: "app/ui/app.js", line: "the app's window" },
];

export function Topo({ files }: { files: number }) {
  const room = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const [scale, setScale] = useState(1);
  // below this width the map cannot be read or pressed, and pictures of it stand in
  const [live, setLive] = useState(false);
  // the map's page is fetched once it is near: it is no part of what a visitor sees first
  const [near, setNear] = useState(false);
  const [picked, setPicked] = useState("src/climb.rs");

  useEffect(() => {
    const fit = () => {
      const width = room.current?.clientWidth || WIDE;
      setLive(width >= 760);
      setScale(Math.min(1, width / WIDE));
    };
    fit();
    const size = new ResizeObserver(fit);
    const view = new IntersectionObserver(([entry]) => entry.isIntersecting && setNear(true), { rootMargin: "900px 0px" });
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
      {live ? (
        <>
          <div className="topo-looks" role="group" aria-label="Files to start from">
            <span>Start with</span>
            {LOOKS.map((look) => (
              <button key={look.file} type="button" aria-pressed={picked === look.file} onClick={() => show(look.file)} title={look.line}>
                {look.file}
              </button>
            ))}
          </div>
          <div className="topo-frame" style={{ height: Math.round(HIGH * scale) }}>
            {near && <iframe ref={frame} title="The code map of Ibexx's own code. Pick a file to see what uses it" src={PAGE} width={WIDE} height={HIGH} style={{ transform: `scale(${scale})` }} />}
          </div>
        </>
      ) : (
        <div className="topo-still">
          <img className="shot" src="/codemap-close.png" alt="The code map in the app's side panel with src/climb.rs picked: under the map, the files that use it and the files it uses, each with the names that join them" width={598} height={1162} loading="lazy" />
          <img className="shot" src="/codemap-reach-close.png" alt="The reach of a change to src/tools.rs, lit on the map: the files that use it, then the files that use those" width={890} height={690} loading="lazy" />
        </div>
      )}
      {/* what can be done with the map is said only where it can be done: on a phone it is a picture */}
      <p className="how topo-how">
        Ibexx&apos;s own code, {files} files.{" "}
        {live ? (
          <>
            Pick a peak. <b>Trace</b> follows the links to another file. <b>Reach</b> lights every file a change would get to. Click the map, then scroll to look closer.
          </>
        ) : (
          <>
            In the app you pick a peak: <b>Trace</b> follows the links to another file, and <b>Reach</b> lights every file a change would get to.
          </>
        )}{" "}
        A <code>.ibexxignore</code> file keeps files out of the map and away from the agent&apos;s file tools.
      </p>
    </div>
  );
}
