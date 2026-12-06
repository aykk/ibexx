import { Benchmarks, Charts } from "@/components/Benchmarks";
import { Demo } from "@/components/Demo";
import { Buttons, Command } from "@/components/Download";
import { Foot } from "@/components/Foot";
import { Mark } from "@/components/Icons";
import { Nav, StarButton } from "@/components/Nav";
import { Route } from "@/components/Route";
import { Summit } from "@/components/Summit";
import { climb, climbCharts, release, steering } from "@/lib/release";

export default function Page() {
  return (
    <>
      <Nav />

      <main>
        <section className="hero">
          {/* the mark stands on the top of the summit, and the route comes up to it */}
          <div className="peak">
            <Summit />
            <Route />
            <Mark size={124} />
          </div>
          <h1>ibexx</h1>
          <p className="tagline">A coding agent harness built for hill-climbing</p>
          <Buttons />
          <Command />
          <p className="meta">
            <span>Fully open-source and written in Rust</span>
          </p>
        </section>

        <Demo />

        <section className="band stacked" id="climb">
          <div className="band-text">
            <h2>Give it a score to climb</h2>
            <p>A change is kept only if the score goes up. The check it never sees says whether the gain is real.</p>
            <pre className="well">{climb.command.replace(/ --/g, " \\\n  --")}</pre>
            <p className="how">{climb.how}</p>
          </div>
          <Charts charts={climbCharts} />
        </section>

        <section className="band stacked" id="benchmarks">
          <div className="band-text">
            <h2>Benchmarks</h2>
            <p>Against Claude Code and Pi on Opus 5.5, same prompt for each, every run counted.</p>
          </div>
          <Benchmarks />
          <Charts charts={steering} />
        </section>

        <section className="get" id="download">
          <div className="peak">
            <Summit />
            <Mark size={64} />
          </div>
          <h2>Get Ibexx</h2>
          <Buttons />
          <Command />
          <p className="meta">
            <a href={release.windowsCli}>Command line for Windows</a>
            <a href={release.macCli}>Command line for Mac</a>
            <a href={release.notes}>Release notes</a>
          </p>
          <StarButton large />
        </section>
      </main>

      <Foot />
    </>
  );
}
