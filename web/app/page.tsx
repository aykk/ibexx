import { Benchmarks, Charts } from "@/components/Benchmarks";
import { Demo } from "@/components/Demo";
import { Choices } from "@/components/Download";
import { Foot } from "@/components/Foot";
import { Mark } from "@/components/Icons";
import { Nav, StarButton } from "@/components/Nav";
import { Route } from "@/components/Route";
import { Summit } from "@/components/Summit";
import { Topo } from "@/components/Topo";
import map from "@/demo/map.json";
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

        <section className="block" id="basecamp">
          <div className="sheet readings">
            <header className="block-head">
              <h2>Basecamp: see what your agents are doing live</h2>
              <p>Basecamp is the panel beside the chat. It fills in while the agent works, from what actually ran. These are its parts, from the session above.</p>
            </header>
            <figure className="reading plan">
              <figcaption>
                <h3>Plan</h3>
                <p>The agent&apos;s plan, step by step. A step gets its tick only when a tool call backs it.</p>
              </figcaption>
              <img src="/basecamp-plan.png" alt="The plan of a session: the goal, four steps each ticked, and under two of them a choice the agent made" width={506} height={685} loading="lazy" />
            </figure>
            <figure className="reading cost">
              <figcaption>
                <h3>Cost</h3>
                <p>Time, tokens, cache hits and dollars so far.</p>
              </figcaption>
              <img src="/basecamp-cost.png" alt="This session: 4 minutes 44 seconds, 95k tokens, 90% from cache, $0.18" width={506} height={349} loading="lazy" />
            </figure>
            <figure className="reading context">
              <figcaption>
                <h3>Context</h3>
                <p>How full the context is. Past 100,000 tokens old tool output is dropped. Your messages stay word for word.</p>
              </figcaption>
              <img src="/basecamp-context.png" alt="The context meter: under 1% full, 90k tokens in, 5k out" width={536} height={61} loading="lazy" />
            </figure>
            <figure className="reading choices">
              <figcaption>
                <h3>Choices</h3>
                <p>Every decision the agent made without asking you. Keep it or reject it. A file it changed that the plan never named is flagged.</p>
              </figcaption>
              <img src="/basecamp-choices.png" alt="Two choices the agent made on its own, each with a tick and a cross, and under them a file that changed and is not in the plan" width={506} height={514} loading="lazy" />
            </figure>
            <figure className="reading saves">
              <figcaption>
                <h3>Save points</h3>
                <p>One before every change. Restore puts the whole folder back.</p>
              </figcaption>
              <img src="/basecamp-saves.png" alt="Eleven save points of one session, each with its time, and a Restore button" width={506} height={725} loading="lazy" />
            </figure>
          </div>
        </section>

        <section className="block" id="map">
          <div className="sheet">
            <header className="block-head split">
              <div>
                <h2>Topo: an ever-evolving map of your code</h2>
                <p>Topo reads the imports of every file and keeps a graph of your project: which file uses which, and which files the rest of the code depends on most. It is made again as the code changes.</p>
              </div>
              <dl className="for">
                <div>
                  <dt>For the agent</dt>
                  <dd>The map sits at the top of its prompt, so it knows where things are defined before it searches.</dd>
                </div>
                <div>
                  <dt>For you</dt>
                  <dd>The app draws it as terrain, the most used files highest. Pick one to see what uses it.</dd>
                </div>
              </dl>
            </header>
            <Topo />
            <p className="how topo-how">
              Ibexx&apos;s own code, {map.files} files. Pick a peak. <b>Trace</b> follows the links to another file. <b>Reach</b> lights every file a change would get to. Click the map, then scroll to look closer. A <code>.ibexxignore</code> file keeps files out of the map and away from the agent&apos;s file tools.
            </p>
          </div>
        </section>

        <section className="block" id="climb">
          <div className="sheet climbing">
            <header className="block-head">
              <h2>Give your agent a score to climb</h2>
              <p>A change is kept only if the score goes up. A second check the agent never sees says whether the gain is real.</p>
              <p className="how">{climb.how}</p>
              <p className="how">
                No number for the goal? <code>--judge</code> has a fresh reviewer compare each try with the best so far.
              </p>
            </header>
            <pre className="well">{climb.command.replace(/ --/g, " \\\n  --")}</pre>
          </div>
        </section>

        <section className="block" id="benchmarks">
          <div className="sheet measured">
            <header className="block-head">
              <h2>Benchmarks</h2>
              <p>Against Claude Code and Pi on Opus 5.5, same prompt for each, every run counted.</p>
            </header>
            <Benchmarks />
            <header className="block-head">
              <h2 className="minor">Topo, measured</h2>
            </header>
            <Charts charts={codemap} />
          </div>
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
