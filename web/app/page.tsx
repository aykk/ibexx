import { Benchmarks } from "@/components/Benchmarks";
import { Demo } from "@/components/Demo";
import { Choices } from "@/components/Download";
import { Foot } from "@/components/Foot";
import { Mark } from "@/components/Icons";
import { Nav, StarButton } from "@/components/Nav";
import { Route } from "@/components/Route";
import { Summit } from "@/components/Summit";
import { Topo } from "@/components/Topo";
import map from "@/demo/map.json";
import { climb, release } from "@/lib/release";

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
          <p className="tagline">A coding agent harness built for long sessions and hill-climbing</p>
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
              <p>The panel next to the chat. It updates as the agent works.</p>
            </header>
            <figure className="reading plan">
              <figcaption>
                <h3>Plan</h3>
              </figcaption>
              <img src="/basecamp-plan.png" alt="The plan of a session: the goal, four steps each ticked, and under two of them a choice the agent made" width={506} height={685} loading="lazy" />
            </figure>
            <div className="reading-stack">
            <figure className="reading cost">
              <figcaption>
                <h3>Cost</h3>
              </figcaption>
              <img src="/basecamp-cost.png" alt="This session: 4 minutes 44 seconds, 95k tokens, 90% from cache, $0.18" width={506} height={349} loading="lazy" />
            </figure>
            <figure className="reading context">
              <figcaption>
                <h3>Context</h3>
              </figcaption>
              <img src="/basecamp-context.png" alt="The context meter: under 1% full, 90k tokens in, 5k out" width={536} height={61} loading="lazy" />
            </figure>
            </div>
            <figure className="reading choices">
              <figcaption>
                <h3>Assumptions</h3>
              </figcaption>
              <img src="/basecamp-choices.png" alt="Two choices the agent made on its own, each with a tick and a cross, and under them a file that changed and is not in the plan" width={506} height={514} loading="lazy" />
            </figure>
            <figure className="reading saves">
              <figcaption>
                <h3>Save points</h3>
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
                <p>A graph of which files use which. It updates as the code changes.</p>
              </div>
              <dl className="for">
                <div>
                  <dt>For the agent</dt>
                  <dd>Its helpers read the map before they search.</dd>
                </div>
                <div>
                  <dt>For you</dt>
                  <dd>Click a file to see what uses it.</dd>
                </div>
              </dl>
            </header>
            <Topo files={map.files} />
          </div>
        </section>

        <section className="block" id="climb">
          <div className="sheet climbing">
            <header className="block-head">
              <h2>Give your agent a score to climb</h2>
              <p>Keeps a change only if the score goes up, and confirms the gain on data the agent never sees.</p>
              <p className="how">{climb.how}</p>
              <p className="how">
                No score? <code>--judge</code> uses a reviewer.
              </p>
            </header>
            <pre className="well">{climb.command.replace(/ --/g, " \\\n  --")}</pre>
          </div>
        </section>

        <section className="block" id="benchmarks">
          <div className="sheet measured">
            <header className="block-head">
              <h2>Benchmarks</h2>
              <p>Ibexx vs Claude Code on Opus 5.5, same prompt.</p>
            </header>
            <Benchmarks />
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
