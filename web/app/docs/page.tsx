import type { Metadata } from "next";
import { Buttons, Command } from "@/components/Download";
import { Foot } from "@/components/Foot";
import { Nav } from "@/components/Nav";
import { climb } from "@/lib/release";

export const metadata: Metadata = {
  title: "Ibexx docs",
  description: "Install Ibexx, start a session, and the commands of the command line and of a chat.",
};

// taken from the program's own help text (ibexx --help, and the help of each command)
const commands = [
  ["chat", "Talk with the agent, one message a line. A line typed while it works reaches it at its next step."],
  ["run", "Run the agent on one task and stop."],
  ["climb", "Try a change, score it, keep it only if the score improves."],
  ["undo", "Put the folder back as it was before the last run changed it. What is there now is kept as a save point first."],
  ["diff", "What changed in the files since the latest session started, line by line."],
  ["snapshot", "Take a save point of the folder and print its id."],
  ["restore", "Make the folder match a save point."],
  ["fork", "Write a save point out as a new, separate folder."],
  ["sessions", "The sessions in this folder that can be carried on."],
  ["log", "What a session did. The latest one unless you name another."],
  ["allowed", "What you allowed for good in this project. With --forget, take one back."],
  ["memory", "The notes kept from earlier sessions in this project. With --forget, take one away."],
  ["settings", "Where the settings file is and what it sets."],
];

const inChat = [
  ["/undo", "Put the files back as they were before your last message that changed them."],
  ["/undo all", "Put the files back as they were before this chat changed any."],
  ["!command", "Run a command yourself, at once: no model, no question. The agent is told what it printed with your next message."],
  ["/plan", "Where the work stands."],
  ["/plan first", "Make your next messages planning turns: the agent reads and lays out a plan, and changes and runs nothing."],
  ["/go", "Start the work that was planned."],
  ["/usage", "Tokens and tool calls so far."],
  ["/rules", "The rules files this session reads."],
  ["/allowed", "What you allowed for good in this project."],
  ["/memory", "The notes kept from earlier sessions in this project."],
  ["/sessions", "The sessions of this project that can be carried on."],
  ["/exit", "End the chat."],
];

const effects = [
  ["read", "Reading and searching files.", "Runs by itself"],
  ["write", "Changing a file. A save point is taken first.", "Runs by itself in the app and in a climb. Asks in run, unless allowed"],
  ["network", "Searching the web, reading a page.", "Asks"],
  ["irreversible", "A shell command, or anything no save point can take back.", "Asks"],
];

const climbing = [
  ["--score", "The command that prints the score as a number on its last line."],
  ["--holdout", "A second scoring command the agent never sees. Measured at the start and for each kept attempt."],
  ["--judge", "In place of --score, for a goal with no number. A fresh reviewer that can only read compares each attempt with the best so far. It is asked twice with the two versions swapped, and the attempt is kept only when both answers name it. Not yet measured against one round of work."],
  ["--hide", "A path the agent may not read or change. Its shell then runs in the OS sandbox, so a command cannot read the path either; with no sandbox the shell is off."],
  ["--protect", "A path the agent may read but not change."],
  ["--sandbox", "Run the scoring commands and an outside agent (--agent) in the OS sandbox: bubblewrap on Linux, sandbox-exec on macOS, an account of its own on Windows after `ibexx sandbox setup`."],
  ["--attempts", "How many attempts to make. 8 unless you say."],
  ["--goal", "Whether a higher or a lower score is better: max or min."],
  ["--repeat", "Run each scoring command this many times and use the median."],
  ["--patience", "Stop after this many attempts in a row that were not kept."],
  ["--target", "Stop as soon as the score is at least this good."],
  ["--resume", "Carry on the latest climb in this folder if it was cut off."],
];

function Table({ head, rows }: { head: string[]; rows: string[][] }) {
  return (
    <table>
      <thead>
        <tr>
          {head.map((name) => (
            <th key={name} scope="col">
              {name}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {rows.map((row) => (
          <tr key={row[0]}>
            {row.map((cell, n) => (
              <td key={n}>{cell}</td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export default function Docs() {
  return (
    <>
      <Nav home={false} />
      <div className="docs">
        <nav className="docs-nav" aria-label="On this page">
          <a href="#install">Install</a>
          <a href="#start">Start</a>
          <a href="#commands">Commands</a>
          <a href="#chat">In a chat</a>
          <a href="#asks">What it asks about</a>
          <a href="#undo">Undo</a>
          <a href="#climb">Climb</a>
          <a href="#map">Code map</a>
          <a href="#ignore">Ignore file</a>
          <a href="#settings">Settings</a>
        </nav>
        <article className="docs-body">
          <h1>Docs</h1>

          <h2 id="install">Install</h2>
          <p>The desktop app:</p>
          <Buttons />
          <p>The command line, built from source. It needs Rust:</p>
          <Command />

          <h2 id="start">Start</h2>
          <p>In the app: choose a project folder, enter an Anthropic API key when it asks, and say what you want done.</p>
          <p>On the command line, in the project folder:</p>
          <pre>{`export ANTHROPIC_API_KEY=...
ibexx chat --provider anthropic --model claude-haiku-5-5`}</pre>
          <p>
            Any server that speaks chat completions works too, a local one included. Its key is read from <code>IBEXX_API_KEY</code>.
          </p>
          <pre>{`ibexx chat --base-url http://localhost:11434/v1 --model <name>`}</pre>
          <p>Or run on your ChatGPT plan. Signing in lists the models the plan offers.</p>
          <pre>{`ibexx login chatgpt
ibexx chat --provider chatgpt --model <one it lists>`}</pre>

          <h2 id="commands">Commands</h2>
          <Table head={["Command", "What it does"]} rows={commands.map(([name, what]) => [`ibexx ${name}`, what])} />
          <p>
            Every command takes <code>--help</code>.
          </p>

          <h2 id="chat">In a chat</h2>
          <Table head={["You type", "What happens"]} rows={inChat} />

          <h2 id="asks">What it asks about</h2>
          <p>Every tool call has one of four effects. Some run by themselves and the rest wait for your yes: for once, for the session, or for good in that project.</p>
          <Table head={["Effect", "What it covers", "Unless you say otherwise"]} rows={effects} />
          <pre>{`ibexx run "fix the failing test" --allow read,write`}</pre>

          <h2 id="undo">Undo</h2>
          <p>A save point of the folder is taken before the first change of every turn. An undo keeps what was there as a save point too, so an undo can be undone.</p>
          <pre>{`ibexx undo          # what the last run changed
ibexx undo --last   # only the most recent step that changed something
ibexx undo --all    # back to where the whole conversation began`}</pre>

          <h2 id="climb">Climb</h2>
          <p>Give it a task and a command that prints a score. Each attempt starts from the best version so far and is kept only if it scores better.</p>
          <pre>{climb.command.replace(/ --/g, " \\\n  --")}</pre>
          <Table head={["Flag", "What it does"]} rows={climbing} />

          <h2 id="map">Code map</h2>
          <p>
            Ibexx reads your code into a graph: every file is a point, joined to the files it imports and ranked by how much of the rest leans on it. <code>ibexx topo</code> prints it. In the app it is a part of Basecamp, drawn as ground with the most used files highest.
          </p>
          <p>
            Pick a file on the map and the list beside it names the files that use it and the files it uses, with the names that join them, the files that change with it, and what it defines. On the map a blue line comes from a file that uses it and an orange line goes to a file it uses. <strong>Add to chat</strong> puts its path in your message, <strong>Ask</strong> starts a question about it. On the large map, <strong>Trace</strong> shows the chain of links to another file you pick, and <strong>Reach</strong> shows how far a change to it gets, step by step, up to four steps. Type in the box to find a file by its name, its folder or a name it defines, and press Enter. The wheel looks closer, a drag moves the map, F fits it again, and Esc steps back.
          </p>
          <p>
            A link comes from an import. A name no import accounts for links by its spelling only where one file defines it. Types are not worked out, so a method called on a value links nothing.
          </p>
          <pre>{`ibexx topo           # print the map
ibexx chat --topo    # put it at the top of the agent's prompt`}</pre>
          <p>
            In a large project, <code>&quot;topo_files&quot;</code> in your settings is the most files the map keeps, 20,000 unless you say. The best ranked stay, and the map says how many were cut.
          </p>

          <h2 id="ignore">Ignore file</h2>
          <p>
            List paths in a <code>.ibexxignore</code> file at the top of the project, written like a <code>.gitignore</code>. The agent&apos;s file tools cannot read, list, search or change them, and they stay out of the code map. The file tools cannot change the file itself.
          </p>
          <pre>{`# .ibexxignore
secrets/
*.pem
data/heldout/
!data/heldout/README.md`}</pre>
          <p>
            A shell command can still reach those files. In a climb, <code>--hide</code> keeps the shell out too.
          </p>

          <h2 id="settings">Settings</h2>
          <p>
            What you would otherwise pass as flags can go in a settings file. <code>ibexx settings</code> prints where it is. A flag on the command line wins over the file.
          </p>
          <pre>{`{
  "provider": "anthropic",
  "model": "claude-opus-5-5",
  "allow": ["read", "write"],
  "fallback": ["claude-sonnet-5-5"],
  "shorten_at": 100000,
  "topo": true,
  "topo_files": 20000
}`}</pre>
          <p>
            <code>fallback</code>: the models asked in turn when the one picked is overloaded. <code>shorten_at</code>: past this many tokens the output of old tool calls is dropped; 0 never shortens. <code>topo</code>: the agent gets the code map. In the app these are in Settings.
          </p>
        </article>
      </div>
      <Foot />
    </>
  );
}
