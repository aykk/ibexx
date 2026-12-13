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
  ["topo", "Print the map of the code: the files the rest of the code uses most, each with its main definitions."],
  ["undo", "Put the folder back as it was before the last run changed it. What is there now is kept as a save point first."],
  ["diff", "What changed in the files since the latest session started, line by line."],
  ["snapshot", "Take a save point of the folder and print its id."],
  ["restore", "Make the folder match a save point."],
  ["fork", "Write a save point out as a new, separate folder."],
  ["sessions", "The sessions in this folder that can be carried on."],
  ["log", "What a session did. The latest one unless you name another."],
  ["allowed", "What you allowed for good in this project. With --forget, take one back."],
  ["memory", "The notes kept from earlier sessions in this project. With --forget, take one away."],
  ["skills", "The skills the agent can load here: yours and the project's."],
  ["settings", "Where the settings file is and what it sets."],
  ["login", "Sign in with an account instead of an API key. ibexx login chatgpt opens ChatGPT's sign-in page."],
  ["logout", "Forget a sign-in on this machine."],
  ["sandbox", "Set up or remove the sandbox. On Windows, sandboxed commands run as a local account of their own, made once with ibexx sandbox setup."],
  ["update", "Put the latest release in the place of this program, checked against the release's checksums."],
];

// the parts of Basecamp, as their buttons are named in the app
const parts = [
  ["Now", "The agent's plan, step by step, with the time, tokens and cost of the session, the changed files, and what runs without asking."],
  ["Done", "The tasks that are finished."],
  ["Choices", "What the agent decided without asking you. Keep each one or reject it. A file it changed that the plan never named is listed too."],
  ["Agents", "This session and the helpers it sent, each with its model and cost."],
  ["History", "The save points of this session, with Restore, and the sessions of the folder."],
  ["Dashboard", "A climb's chart: every attempt, its score, and whether it was kept."],
  ["Code map", "Topo, the map of your code."],
];

// the modes under the message box
const modes = [
  ["Chat", "The agent answers and does what you ask."],
  ["Plan", "The agent only reads until you start the work."],
  ["Until done", "It keeps going until the checks pass and a reviewer agrees."],
  ["Climb", "It tries one change at a time and keeps it only if the score improves. With Score left blank, a reviewer decides."],
];

const inChat = [
  ["/undo", "Put the files back as they were before your last message that changed them."],
  ["/undo all", "Put the files back as they were before this chat changed any."],
  ["!command", "Run a command yourself, at once: no model, no question. The agent is told what it printed with your next message."],
  ["/plan", "Where the work stands."],
  ["/plan first", "Make your next messages planning turns: the agent reads and lays out a plan, and changes and runs nothing."],
  ["/go", "Start the work that was planned."],
  ["/usage", "Tokens and tool calls so far."],
  ["/help", "The commands of a chat."],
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
  ["--judge", "In place of --score, for a goal with no number. A fresh reviewer that can only read compares each attempt with the best so far. It is asked twice with the two versions swapped, and the attempt is kept only when both answers name it. On 30 bug fixes with a small model and 3 attempts it fixed no more than one run did (50 of 60 against 51) and cost six times as much."],
  ["--hide", "A path the agent may not read or change. Its shell and the scoring command then run in the OS sandbox, so a command cannot read the path either; the held-out command can. With no sandbox on the computer a climb with a score command does not start, and one with --judge runs with the shell off."],
  ["--protect", "A path the agent may read but not change."],
  ["--sandbox", "Run the scoring commands and an outside agent (--agent) in the OS sandbox: bubblewrap on Linux, sandbox-exec on macOS, an account of its own on Windows after `ibexx sandbox setup`."],
  ["--attempts", "How many attempts to make. 8 unless you say."],
  ["--goal", "Whether a higher or a lower score is better: max or min."],
  ["--repeat", "Run each scoring command this many times and use the median."],
  ["--noise-runs", "Score the unchanged start this many times first, to learn how far the score moves when nothing changed. An attempt is kept only if it beats the best by more than that. 3 unless you say."],
  ["--min-delta", "Keep an attempt only if it beats the best score by more than this."],
  ["--patience", "Stop after this many attempts in a row that were not kept. 2 unless set, in a climb that carries its conversation on; 0 for no such limit."],
  ["--fresh", "Start every attempt from nothing. Without it one conversation runs through the climb: after each attempt the agent is told what was kept or thrown away and goes on from there, and the climb ends when it sees nothing left to try."],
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
          <a href="#app">The app</a>
          <a href="#commands">Commands</a>
          <a href="#chat">In a chat</a>
          <a href="#asks">What it asks about</a>
          <a href="#undo">Undo</a>
          <a href="#until">Until it passes</a>
          <a href="#climb">Climb</a>
          <a href="#map">Topo</a>
          <a href="#ignore">Ignore file</a>
          <a href="#settings">Settings</a>
        </nav>
        <article className="docs-body">
          <h1>Docs</h1>

          <h2 id="install">Install</h2>
          <p>The desktop app:</p>
          <Buttons />
          <p>The command line, in one line:</p>
          <Command />
          <p>
            <code>ibexx update</code> puts the latest release in its place.
          </p>

          <h2 id="start">Start</h2>
          <p>In the app: enter an API key for Anthropic or Gemini, sign in with ChatGPT, or give the address of any server that speaks chat completions. Then open a project folder and say what you want done.</p>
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

          <h2 id="app">The app</h2>
          <p>
            Each tab is a session of its own and keeps working when it is not on screen. Ctrl+T opens a tab, Ctrl+W closes it, Ctrl+Tab goes to the next. On a Mac the settings open with Cmd+comma, elsewhere with Ctrl+comma.
          </p>
          <p>The button under the message box sets the mode:</p>
          <Table head={["Mode", "What it does"]} rows={modes} />
          <p>Basecamp is the panel beside the chat. It fills in while the agent works:</p>
          <Table head={["Part", "What it shows"]} rows={parts} />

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
          <p>With commands allowed, a command that names a path outside the project folder still asks first. A run with nobody to ask is not stopped.</p>

          <h2 id="undo">Undo</h2>
          <p>A save point of the folder is taken before the first change of every turn. An undo keeps what was there as a save point too, so an undo can be undone.</p>
          <pre>{`ibexx undo          # what the last run changed
ibexx undo --last   # only the most recent step that changed something
ibexx undo --all    # back to where the whole conversation began`}</pre>

          <h2 id="until">Until it passes</h2>
          <p>
            Give a task a command that must pass. It runs each time the agent finishes, and when it fails its output goes back to the agent for another round. With <code>--review</code>, a fresh reviewer that has not seen the conversation then reads the task and the changes and says pass or fail. In the app this is the mode Until done.
          </p>
          <pre>{`ibexx run "fix the failing test" --until "cargo test" --review`}</pre>

          <h2 id="climb">Climb</h2>
          <p>Give it a task and a command that prints a score. Each attempt starts from the best version so far and is kept only if it scores better. In the app a climb is a turn of the chat it is started in: its tries start from the conversation, and what came of it is told to the conversation.</p>
          <pre>{climb.command.replace(/ --/g, " \\\n  --")}</pre>
          <Table head={["Flag", "What it does"]} rows={climbing} />

          <h2 id="map">Topo, the code map</h2>
          <p>
            Topo reads the imports of every file and keeps a graph of your project: every file is a point, joined to the files it imports and ranked by how much of the rest leans on it. It is made again as the code changes. <code>ibexx topo</code> prints it. In the app it is a part of Basecamp, drawn as ground with the most used files highest.
          </p>
          <p>
            Pick a file on the map and the list beside it names the files that use it and the files it uses, with the names that join them, the files that change with it, and what it defines. On the map a blue line comes from a file that uses it and an orange line goes to a file it uses.
          </p>
          <p>
            <strong>Add to chat</strong> puts the file&apos;s path in your message, and <strong>Ask</strong> starts a question about it. On the large map, <strong>Trace</strong> shows the chain of links to another file you pick, and <strong>Reach</strong> shows how far a change to it gets, step by step, up to four steps.
          </p>
          <p>
            Type in the box to find a file by its name, its folder or a name it defines, and press Enter. The wheel looks closer, a drag moves the map, F fits it again, and Esc steps back.
          </p>
          <p>
            A link comes from an import. A name no import accounts for links by its spelling only where one file defines it. Types are not worked out, so a method called on a value links nothing.
          </p>
          <pre>{`ibexx topo                # print the map
ibexx chat --topo         # put it at the top of the agent's prompt
ibexx chat --topo-tools   # and give the agent its four look-up tools`}</pre>
          <p>
            The four tools say what a change reaches, which code nothing uses, and answer several look-ups in one call. The helpers the agent sends to look things up read the map unless <code>&quot;topo&quot;: false</code> is in your settings.
          </p>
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
  "shorten_at": 500000,
  "topo": true,
  "topo_files": 20000
}`}</pre>
          <p>
            <code>fallback</code>: the models asked in turn when the one picked is overloaded. <code>shorten_at</code>: past this many tokens the output of old tool calls is dropped; 0 never shortens. <code>command_memory_gb</code>: the most memory a command and what it started may hold before it is ended; three quarters of the machine's unless set, 0 for no limit. <code>topo</code>: the agent gets the code map. In the app these are in Settings.
          </p>
        </article>
      </div>
      <Foot />
    </>
  );
}
