"use client";

import { useEffect, useState } from "react";
import { release } from "@/lib/release";
import { GitHubLogo, Mark, Star, XLogo } from "./Icons";

// how many stars the repository has, asked of GitHub when the page opens. nothing is shown
// until GitHub has answered: a number made up here would be a guess.
function useStars() {
  const [stars, setStars] = useState<number | null>(null);
  useEffect(() => {
    let live = true;
    const ask = () =>
      fetch(release.api)
        .then((answer) => (answer.ok ? answer.json() : null))
        .then((repo) => {
          if (live && repo && typeof repo.stargazers_count === "number") setStars(repo.stargazers_count);
        })
        .catch(() => {});
    ask();
    // and again every few minutes while the page stays open
    const again = setInterval(ask, 5 * 60 * 1000);
    return () => {
      live = false;
      clearInterval(again);
    };
  }, []);
  return stars;
}

export function StarButton({ large = false }: { large?: boolean }) {
  const stars = useStars();
  return (
    <a className={large ? "star large" : "star"} href={release.repo}>
      <GitHubLogo size={large ? 17 : 15} />
      <span>Star on GitHub</span>
      {stars !== null && (
        <span className="count">
          <Star size={13} />
          {stars.toLocaleString("en-US")}
        </span>
      )}
    </a>
  );
}

export function Nav({ home = true }: { home?: boolean }) {
  const at = home ? "" : "/";
  return (
    <header className="nav">
      <span className="brand-line">
        <a className="brand" href="/" aria-label="Ibexx">
          <Mark size={22} />
          <span className="name">ibexx</span>
        </a>
        {/* the version on show everywhere on the site, and the way to what changed in it */}
        <a className="version" href={release.notes} title="Release notes">
          v{release.version}
        </a>
      </span>
      <nav>
        <a href="/docs/">Docs</a>
        <a href={`${at}#download`}>Download</a>
        <a href={`${at}#benchmarks`}>Benchmarks</a>
      </nav>
      <span className="spacer" />
      <StarButton />
      <a className="plain" href={release.x} aria-label="Ibexx's maker on X">
        <XLogo />
      </a>
    </header>
  );
}
