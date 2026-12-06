import { release } from "@/lib/release";

export function Foot() {
  return (
    <footer className="foot">
      <span>Ibexx {release.version}</span>
      <span>MIT or Apache-2.0</span>
      <span className="spacer" />
      <a href="/docs/">Docs</a>
      <a href={release.repo}>GitHub</a>
      <a href={release.x}>@4aykk</a>
    </footer>
  );
}
