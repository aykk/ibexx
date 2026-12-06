"use client";

import { useEffect, useState } from "react";
import { release } from "@/lib/release";

type System = "windows" | "mac" | "linux" | "phone";

// which system the visitor is on. the page is built for Windows, where the installer is, and
// corrects itself once it can see.
function systemOf(agent: string): System {
  if (/Android|iPhone|iPad|iPod/i.test(agent)) return "phone";
  if (/Windows/i.test(agent)) return "windows";
  if (/Macintosh|Mac OS X/i.test(agent)) return "mac";
  return "linux";
}

function Copy({ text, label = "Copy" }: { text: string; label?: string }) {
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
      {done ? "Copied" : label}
    </button>
  );
}

export function Download() {
  const [system, setSystem] = useState<System>("windows");
  useEffect(() => setSystem(systemOf(navigator.userAgent)), []);

  const command = (
    <div className="command">
      <code>{release.cargo}</code>
      <Copy text={release.cargo} />
    </div>
  );

  if (system === "phone") {
    return (
      <div className="get">
        <p className="get-note">Ibexx runs on a computer. Send yourself the link.</p>
        <div className="command">
          <code>{release.repo.replace("https://", "")}</code>
          <Copy text={release.repo} label="Copy link" />
        </div>
        <div className="get-row">
          <a className="button" href={release.windowsInstaller}>
            Download for Windows
          </a>
          <span className="meta">
            <span>{release.version}</span>
            <span>{release.installerSize}</span>
          </span>
        </div>
      </div>
    );
  }

  return (
    <div className="get">
      {system === "windows" ? (
        <div className="get-row">
          <a className="button" href={release.windowsInstaller}>
            Download for Windows
          </a>
          <span className="meta">
            <span>{release.version}</span>
            <span>{release.installerSize}</span>
            <span>Test build</span>
          </span>
        </div>
      ) : (
        <p className="get-note">
          {system === "mac" ? "On a Mac" : "On Linux"} the command line builds from source today. There is no desktop
          app for {system === "mac" ? "macOS" : "Linux"} to download yet.
        </p>
      )}
      {command}
      <p className="small">
        {system === "windows" ? (
          <>
            The command builds the command line from source and needs Rust. Or take the{" "}
            <a href={release.windowsCli}>command line as one file</a> ({release.cliSize}).
          </>
        ) : (
          <>
            Needs Rust. On Windows there is an <a href={release.windowsInstaller}>installer for the desktop app</a>.
          </>
        )}{" "}
        Ibexx works with an Anthropic API key, and from the command line with any OpenAI-compatible address.
      </p>
    </div>
  );
}
