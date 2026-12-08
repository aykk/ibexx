"use client";

import { useEffect, useState } from "react";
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

// the command line in one line, for the system the visitor is on
export function Command() {
  const [os, setOs] = useState<"unix" | "windows">("unix");
  useEffect(() => {
    if (/windows/i.test(navigator.userAgent)) setOs("windows");
  }, []);
  const line = release.install[os];
  return (
    <div className="install">
      <div className="tabs" role="tablist">
        <button role="tab" aria-selected={os === "unix"} onClick={() => setOs("unix")}>
          Mac and Linux
        </button>
        <button role="tab" aria-selected={os === "windows"} onClick={() => setOs("windows")}>
          Windows
        </button>
      </div>
      <div className={os === "windows" ? "command powershell" : "command"}>
        <code>{line}</code>
        <Copy text={line} />
      </div>
    </div>
  );
}

// the app and the command line, each said for what it is
export function Choices() {
  return (
    <div className="choices">
      <div className="choice">
        <span className="choice-label">Desktop app</span>
        <Buttons />
      </div>
      <span className="or">or</span>
      <div className="choice">
        <span className="choice-label">Command line</span>
        <Command />
      </div>
    </div>
  );
}
