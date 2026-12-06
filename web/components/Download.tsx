"use client";

import { useState } from "react";
import { release } from "@/lib/release";
import { AppleLogo, WindowsLogo } from "./Icons";

function Copy({ text }: { text: string }) {
  const [done, setDone] = useState(false);
  return (
    <button
      className="copy"
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(text);
          setDone(true);
          setTimeout(() => setDone(false), 1600);
        } catch {
          // no clipboard here: the text is on screen to be selected by hand
        }
      }}
    >
      {done ? "Copied" : "Copy"}
    </button>
  );
}

export function Buttons() {
  return (
    <div className="buttons">
      <a className="button" href={release.windows}>
        <WindowsLogo />
        Download for Windows
      </a>
      <a className="button" href={release.mac}>
        <AppleLogo />
        Download for Mac
      </a>
    </div>
  );
}

export function Command() {
  return (
    <div className="command">
      <code>{release.cargo}</code>
      <Copy text={release.cargo} />
    </div>
  );
}
