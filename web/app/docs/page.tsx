import type { Metadata } from "next";
import { Buttons, Command } from "@/components/Download";
import { Foot } from "@/components/Foot";
import { Nav } from "@/components/Nav";
import { climb } from "@/lib/release";

export const metadata: Metadata = {
  title: "Ibexx docs",
  description: "How to install Ibexx, start a session, and use its commands on the command line and in a chat.",
};

// taken from the program's own help text (ibexx --help, and the help of each command)
const commands = [
  ["chat", "Chat with the agent. If you type while it is working, it reads your message at its next step."],
  ["run", "Run the agent on one task and stop."],
  ["climb", "Have the agent try changes and keep each one only if the score improves."],
  ["topo", "Print the code map: the files the rest of the code uses most, with the main things each one defines."],
  ["undo", "Put the folder back to how it was before the last run changed it. The current state is saved first, so you can undo the undo."],
  ["diff", "Show what changed since the latest session started, line by line."],
  ["snapshot", "Take a save point of the folder and print its id."],
  ["restore", "Make the folder match a save point."],
  ["fork", "Write a save point out as a new, separate folder."],
  ["sessions", "List the sessions in this folder that you can continue."],
  ["log", "Show what a session did: the latest one, unless you name another."],
  ["allowed", "List what you have permanently allowed in this project. --forget removes one."],
  ["memory", "List the notes kept from earlier sessions in this project. --forget removes one."],
  ["skills", "List the skills the agent can load here, both yours and the project's."],
  ["settings", "Show where the settings file is and what it sets."],
  ["login", "Sign in with an account instead of an API key. ibexx login chatgpt opens ChatGPT's sign-in page."],
  ["logout", "Sign out on this machine."],
  ["sandbox", "Set up or remove the sandbox. On Windows, sandboxed commands run under a separate local account, which ibexx sandbox setup creates once."],
  ["update", "Replace this program with the latest release, after checking it against the release's checksums."],
];

// the parts of Basecamp, as their buttons are named in the app
const parts = [
  ["Now", "The agent's plan, along with the session's time, tokens and cost, the files it changed and what it may run without asking."],
  ["Done", "Finished tasks."],
  ["Assumptions", "What the agent decided on its own: keep it, reject it, or click it to correct it. Under them, changes it didn't mention, found in the files: a package added, a function left unfinished, a test weakened, a file outside the plan."],
  ["Agents", "This session and its helper agents, each with its model and cost."],
  ["History", "This session's save points, each with a Restore button, and the folder's other sessions."],
  ["Dashboard", "A climb's chart: every attempt, its score, and whether it was kept."],
  ["Code map", "Topo, the map of your code."],
];

// the modes under the message box
const modes = [
  ["Chat", "The agent answers and does what you ask."],
  ["Plan", "The agent only reads and plans until you tell it to start."],
  ["Until done", "It keeps going until the checks pass and a reviewer agrees."],
  ["Climb", "It tries one change at a time and keeps it only if the score improves. If you leave Score blank, a reviewer decides instead."],
];

const inChat = [
  ["/undo", "Put the files back as they were before your last message that changed them."],
  ["/undo all", "Put the files back as they were before this chat changed any."],
  ["!command", "Run a command yourself, right away, without the model. The agent sees its output along with your next message."],
  ["/plan", "Show the plan and how far along it is."],
  ["/plan first", "Make your next messages planning turns: the agent reads and writes a plan, but changes nothing and runs nothing."],
  ["/go", "Start the work that was planned."],
  ["/usage", "Show tokens and tool calls so far."],
  ["/help", "List the chat commands."],
  ["/rules", "List the rules files this session reads."],
  ["/allowed", "List what you have permanently allowed in this project."],
  ["/memory", "List the notes kept from earlier sessions in this project."],
  ["/sessions", "List this project's sessions that you can continue."],
  ["/exit", "End the chat."],
];

const effects = [
  ["read", "Reading and searching files.", "Runs without asking"],
  ["write", "Changing a file. Ibexx takes a save point first.", "Runs without asking in the app and in a climb. In run it asks, unless you allowed it"],
  ["network", "Searching the web or reading a page.", "Asks"],
  ["irreversible", "A shell command, or anything else a save point cannot undo.", "Asks"],
];

const climbing = [
  ["--score", "The command that prints the score as a number on its last line."],
  ["--holdout", "A second scoring command that the agent never sees. It runs at the start and after each kept attempt."],
  ["--judge", "Use this instead of --score when the goal has no number. A separate reviewer, which can only read, compares each attempt with the best so far. Ibexx asks it twice with the two versions swapped and keeps the attempt only if both answers pick it."],
  ["--hide", "A path the agent may not read or change. The agent's shell and the scoring command then run in the OS sandbox, so commands cannot read the path either, though the held-out command can. If the computer has no sandbox, a climb with a scoring command will not start, and a climb with --judge runs with the shell turned off."],
  ["--protect", "A path the agent may read but not change."],
  ["--sandbox", "Run the scoring commands and an outside agent (--agent) in the OS sandbox: bubblewrap on Linux, sandbox-exec on macOS, an account of its own on Windows after `ibexx sandbox setup`."],
  ["--attempts", "How many attempts to make. The default is 8."],
  ["--goal", "Whether a higher or a lower score is better: max or min."],
  ["--repeat", "Run each scoring command this many times and use the median."],
  ["--noise-runs", "Score the unchanged starting version this many times first, to see how much the score moves when nothing has changed. An attempt is kept only if it beats the best by more than that. The default is 3."],
  ["--min-delta", "Keep an attempt only if it beats the best score by more than this."],
  ["--patience", "Stop after this many attempts in a row that were not kept. The default is 2 when the climb runs as one conversation, and 0 removes the limit. With --judge, misses count only once a version has been kept."],
  ["--fresh", "Start every attempt from scratch. Without it, the whole climb is one conversation: after each attempt the agent is told what was kept or thrown away and continues from there, and the climb ends when the agent sees nothing left to try."],
  ["--target", "Stop as soon as the score is at least this good."],
  ["--resume", "Continue the latest climb in this folder if it was cut off."],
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
            {/* on a phone the rows stand one under another, and a third column says its name */}
            {row.map((cell, n) => (
              <td key={n} data-label={n >= 2 ? head[n] : undefined}>
                {cell}
              </td>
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
            The app shows an Update button at the top right when a newer release is out, and installs it in one click. On the command line, <code>ibexx chat</code> asks once a day whether to update, and <code>ibexx update</code> replaces it with the latest release.
          </p>

          <h2 id="start">Start</h2>
          <p>In the app: enter an API key for Anthropic or Gemini, sign in with ChatGPT, or give the address of any server that speaks chat completions. Then open a project folder and say what you want done.</p>
          <p>On the command line, in the project folder:</p>
          <pre>{`export ANTHROPIC_API_KEY=...
ibexx chat`}</pre>
          <p>
            That runs on Claude Opus 5.5. <code>--model claude-haiku-5-5</code> picks another.
          </p>
          <p>
            Any server that speaks chat completions works too, including a local one. Ibexx reads its key from <code>IBEXX_API_KEY</code>.
          </p>
          <pre>{`ibexx chat --base-url http://localhost:11434/v1 --model <name>`}</pre>
          <p>You can also run on your ChatGPT plan. After you sign in, Ibexx lists the models the plan offers.</p>
          <pre>{`ibexx login chatgpt
ibexx chat --provider chatgpt --model <one it lists>`}</pre>

          <h2 id="app">The app</h2>
          <p>
            Each tab is its own session and keeps working while you look at another. Ctrl+T opens a tab, Ctrl+W closes it and Ctrl+Tab goes to the next. Settings open with Cmd+comma on a Mac and Ctrl+comma elsewhere.
          </p>
          <p>The button under the message box sets the mode:</p>
          <Table head={["Mode", "What it does"]} rows={modes} />
          <p>Basecamp is the panel next to the chat. It updates while the agent works and has these parts:</p>
          <Table head={["Part", "What it shows"]} rows={parts} />

          <h2 id="commands">Commands</h2>
          <Table head={["Command", "What it does"]} rows={commands.map(([name, what]) => [`ibexx ${name}`, what])} />
          <p>
            Every command takes <code>--help</code>.
          </p>

          <h2 id="chat">In a chat</h2>
          <Table head={["You type", "What happens"]} rows={inChat} />

          <h2 id="asks">What it asks about</h2>
          <p>Every tool call has one of four effects. Some run without asking and the rest wait for your approval, which you can give once, for the session, or permanently for that project.</p>
          <Table head={["Effect", "What it covers", "Unless you say otherwise"]} rows={effects} />
          <pre>{`ibexx run "fix the failing test" --allow read,write`}</pre>
          <p>Even when you have allowed commands, a command that names a path outside the project folder still asks first. A run with nobody there to ask runs the command anyway.</p>

          <h2 id="undo">Undo</h2>
          <p>Ibexx takes a save point of the folder before the first change of every turn. An undo also saves the state it replaces, so you can undo the undo.</p>
          <pre>{`ibexx undo          # what the last run changed
ibexx undo --last   # only the most recent step that changed something
ibexx undo --all    # back to where the whole conversation began`}</pre>

          <h2 id="until">Until it passes</h2>
          <p>
            Give the task a command that must pass. Ibexx runs it each time the agent finishes, and if it fails, the output goes back to the agent for another round. With <code>--review</code>, a separate reviewer that has not seen the conversation then reads the task and the changes and says pass or fail. In the app this is the Until done mode.
          </p>
          <pre>{`ibexx run "fix the failing test" --until "cargo test" --review`}</pre>

          <h2 id="climb">Climb</h2>
          <p>Give it a task and a command that prints a score. Each attempt starts from the best version so far, and Ibexx keeps it only if it scores better. In the app, a climb is one turn of the chat you start it in: its tries start from that conversation, and the result is reported back to it.</p>
          <pre>{climb.command.replace(/ --/g, " \\\n  --")}</pre>
          <Table head={["Flag", "What it does"]} rows={climbing} />

          <h2 id="map">Topo, the code map</h2>
          <p>
            Topo reads the imports of every file and keeps a graph of your project: every file is a point, joined to the files it imports and ranked by how much of the rest depends on it. The map updates as the code changes. <code>ibexx topo</code> prints it, and in the app it is part of Basecamp, drawn as terrain with the most-used files highest.
          </p>
          <p>
            Click a file on the map and the list next to it shows the files that use it and the files it uses, the names that link them, the files that change with it, and what it defines. On the map, a blue line comes from a file that uses it and an orange line goes to a file it uses.
          </p>
          <p>
            <strong>Add to chat</strong> puts the file&apos;s path in your message, and <strong>Ask</strong> starts a question about it. On the large map, <strong>Trace</strong> shows the chain of links to another file you pick, and <strong>Reach</strong> shows how far a change to it would spread, one step at a time, up to four steps.
          </p>
          <p>
            Type in the box to find a file by its name, its folder or something it defines, then press Enter. Scroll to zoom, drag to move the map, press F to fit it to the window and Esc to go back.
          </p>
          <p>
            Links come from imports. A name that no import explains is linked by its spelling, but only when exactly one file defines it. Topo does not work out types, so a method called on a value creates no link.
          </p>
          <pre>{`ibexx topo                # print the map
ibexx chat --topo         # put it at the top of the agent's prompt
ibexx chat --topo-tools   # and give the agent its four look-up tools`}</pre>
          <p>
            The four tools tell the agent what a change would reach and which code nothing uses, and they can answer several lookups in one call. The agent's helper agents read the map unless <code>&quot;topo&quot;: false</code> is in your settings.
          </p>
          <p>
            In a large project, <code>&quot;topo_files&quot;</code> in your settings caps how many files the map keeps (20,000 by default). The highest-ranked files stay, and the map tells you how many were left out.
          </p>

          <h2 id="ignore">Ignore file</h2>
          <p>
            List paths in a <code>.ibexxignore</code> file at the top of the project, using the same syntax as a <code>.gitignore</code>. The agent&apos;s file tools cannot read, list, search or change those paths, and they stay out of the code map. The file tools cannot change the <code>.ibexxignore</code> file either.
          </p>
          <pre>{`# .ibexxignore
secrets/
*.pem
data/heldout/
!data/heldout/README.md`}</pre>
          <p>
            A shell command can still reach those files. In a climb, <code>--hide</code> blocks the shell as well.
          </p>

          <h2 id="settings">Settings</h2>
          <p>
            Anything you would pass as a flag can go in a settings file instead. <code>ibexx settings</code> prints where the file is. A flag on the command line overrides the file.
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
            <code>fallback</code> lists the models to try, in order, when the one you picked is overloaded. <code>shorten_at</code> is the number of tokens after which Ibexx drops the output of old tool calls; 0 turns that off. <code>command_memory_gb</code> is the most memory a command and anything it started may hold before Ibexx ends it; the default is three quarters of the machine&apos;s memory, and 0 removes the limit. <code>topo</code> gives the agent the code map. In the app, these are all in Settings.
          </p>
        </article>
      </div>
      <Foot />
    </>
  );
}
