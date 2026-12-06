import { Demo } from "@/components/Demo";
import { Download } from "@/components/Download";
import { Mark } from "@/components/Mark";
import { measured, release } from "@/lib/release";

// what it does, in the words its owner uses for it. each line is something the recording
// above shows, or a command that is in the release.
const does = [
  {
    what: "You see the work",
    how: "One line for every tool call, the plan as the agent keeps it, and time, tokens, the cached share and cost while it runs.",
  },
  {
    what: "You can steer it",
    how: "A note typed while it works is read at its next step. Stop cuts off a reply and ends a running command at once.",
  },
  {
    what: "Every step can be undone",
    how: "A save point is taken before each change. Undo puts the folder back and keeps what was there, so an undo can be undone too.",
  },
  {
    what: "It asks before it acts",
    how: "Commands, the network and writes that no save point holds wait for your yes: for once, for the session, or for good in that project.",
  },
  {
    what: "It can climb",
    how: "Give ibexx climb a command that prints a score. It keeps a change only if the score improves, checked on tests the agent never sees.",
  },
];

export default function Page() {
  return (
    <>
      <header className="frame top">
        <a className="brand" href="/" aria-label="Ibexx">
          <Mark />
          <span className="name">ibexx</span>
        </a>
        <span className="spacer" />
        <nav>
          <a href={release.repo}>GitHub</a>
          <a href={release.x}>X</a>
          <a href="#get">Download</a>
        </nav>
      </header>

      <main>
        <section className="hero" id="get">
          <h1>the coding harness i always wished i had</h1>
          <p className="lede">
            Ibexx is an open-source agent harness written in Rust, with a command line and a desktop app. You see what
            the agent is doing, you can steer or stop it in the middle of a task, and every step it took can be undone.
          </p>
          <Download />
        </section>

        <Demo />

        <section className="does">
          <h2>What it does</h2>
          <dl>
            {does.map((line) => (
              <div key={line.what}>
                <dt>{line.what}</dt>
                <dd>{line.how}</dd>
              </div>
            ))}
          </dl>
        </section>

        <section className="measured">
          <h2>What I measured</h2>
          <table>
            <tbody>
              {measured.map((row) => (
                <tr key={row.what}>
                  <th scope="row">{row.what}</th>
                  <td className="figure">{row.figure}</td>
                  <td>
                    {row.beside}
                    <span className="how">{row.how}</span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      </main>

      <footer className="frame bottom">
        <span>Ibexx {release.version}</span>
        <span>MIT or Apache-2.0</span>
        <span className="spacer" />
        <a href={release.notes}>Release notes</a>
        <a href={release.repo}>GitHub</a>
        <a href={release.x}>@4aykk</a>
      </footer>
    </>
  );
}
