import { Benchmarks, Charts } from "@/components/Benchmarks";
import { Demo } from "@/components/Demo";
import { Choices } from "@/components/Download";
import { Foot } from "@/components/Foot";
import { Mark } from "@/components/Icons";
import { Nav, StarButton } from "@/components/Nav";
import { Route } from "@/components/Route";
import { Summit } from "@/components/Summit";
import { climb, codemap, release } from "@/lib/release";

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
          <p className="tagline">A coding agent harness for long sessions and for climbing to a goal</p>
          <Choices />
          <p className="meta">
            <span>Fully open-source and written in Rust</span>
          </p>
        </section>

        <Demo />

        <section className="band slim" id="basecamp">
          <div className="band-text">
            <h2>See what it is doing</h2>
            <p>Basecamp is the panel beside the chat. It checks the agent&apos;s plan against what actually ran, lists the choices it made on its own, and shows what changed and what it cost.</p>
            <p>Type while it works and it reads your note at its next step. Every change has a save point to go back to. Past 100,000 tokens a long session drops old tool output and keeps your messages word for word.</p>
          </div>
          <img className="shot" src="/basecamp.png" alt="Basecamp beside a session: the plan with each step ticked, time, tokens, cost, the changed file and what runs without asking" width={599} height={1492} />
        </section>

        <section className="band stacked" id="climb">
          <div className="band-text">
            <h2>Give your agent a score to climb</h2>
            <p>A change is kept only if the score goes up. The check it never sees says whether the gain is real.</p>
            <pre className="well">{climb.command.replace(/ --/g, " \\\n  --")}</pre>
            <p className="how">{climb.how}</p>
            <p className="how">
              No number for the goal? <code>--judge</code> has a fresh reviewer compare each try with the best so far.
            </p>
          </div>
        </section>

        <section className="band stacked" id="map">
          <div className="band-text">
            <h2>A map of your code</h2>
            <p>Ibexx reads your code into a graph: every file is a point, joined to the files whose names it uses and ranked by how much of the rest leans on it. The agent reads it to find where things are defined and used. The app draws it as ground, the most used files highest.</p>
          </div>
          <picture>
            {/* on a phone, the middle of the map at a size its names can be read */}
            <source media="(max-width: 760px)" srcSet="/codemap-close.png" />
            <img className="shot" src="/codemap.png" alt="The code map of Ibexx's own code: each file a peak, the most used highest, with dashed trails from src/climb.rs to the files it uses and the files that use it" width={2360} height={1416} />
          </picture>
          <p className="how">
            Ibexx&apos;s own code, 201 files. A <code>.ibexxignore</code> file keeps files out of the map and away from the agent&apos;s file tools.
          </p>
        </section>

        <section className="band stacked" id="benchmarks">
          <div className="band-text">
            <h2>Benchmarks</h2>
            <p>Against Claude Code and Pi on Opus 5.5, same prompt for each, every run counted.</p>
          </div>
          <Benchmarks />
          <div className="band-text">
            <h2 className="minor">The code map, measured</h2>
          </div>
          <Charts charts={codemap} />
        </section>

        <section className="get" id="download">
          <div className="peak">
            <Summit />
            <Mark size={64} />
          </div>
          <h2>Get Ibexx</h2>
          <Choices />
          <p className="meta">
            <a href={release.notes}>Release notes</a>
          </p>
          <StarButton large />
        </section>
      </main>

      <Foot />
    </>
  );
}
