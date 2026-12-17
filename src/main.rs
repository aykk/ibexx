use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use ibexx::agent::{
    keep_in, leave_note, own_brief, save_conversation, take_note, Agent, ShortenBy, Stop,
    SAVE_POINT, START_POINT,
};
use ibexx::allowed::{printable, Allowed, Rule};
use ibexx::auth;
use ibexx::budget::Budget;
use ibexx::climb::{self, AttemptRun, Climb, Ended, Goal, Scorer};
use ibexx::commands;
use ibexx::consult;
use ibexx::effects::{Approver, Effect, Policy};
use ibexx::eventlog::{Event, EventLog};
use ibexx::home;
use ibexx::mcp;
use ibexx::model::{Anthropic, Cache, ChatGpt, Message, Model, OpenAiCompat, ScriptedModel, Usage};
use ibexx::sandbox::Sandbox;
use ibexx::sessions;
use ibexx::settings::{self, Settings};
use ibexx::skills;
use ibexx::snapshot::{Store, Undone};
use ibexx::standing;
use ibexx::tools::{run_sh_env, PathRules, Registry, ToolCtx};
use ibexx::web;
use serde_json::Value;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Parser)]
#[command(
    name = "ibexx",
    version,
    about = "A coding agent harness built for long sessions and hill-climbing."
)]
struct Cli {
    /// Project directory to work in.
    #[arg(long, global = true, default_value = ".")]
    workspace: PathBuf,
    #[command(subcommand)]
    command: Cmd,
}

/// Options that decide which model runs and what it may do.
#[derive(Args)]
struct AgentArgs {
    /// Replay model responses from a JSON script instead of calling a model.
    #[arg(long)]
    script: Option<PathBuf>,
    /// Whose API to speak. `anthropic` is Anthropic's own, with prompt
    /// caching, and needs only --model. `gemini` is Google's, through its
    /// OpenAI-style endpoint, with the key in GEMINI_API_KEY. `chatgpt` runs
    /// on the ChatGPT plan signed in with `ibexx login chatgpt`, and needs
    /// only --model. Without this, --base-url names a chat-completions endpoint.
    #[arg(long)]
    provider: Option<String>,
    /// Base URL of a chat-completions endpoint, such as http://localhost:11434/v1.
    #[arg(long)]
    base_url: Option<String>,
    /// Model name to request from the endpoint.
    #[arg(long)]
    model: Option<String>,
    /// Environment variable holding the API key. Defaults to
    /// ANTHROPIC_API_KEY for `--provider anthropic`, GEMINI_API_KEY for
    /// `--provider gemini` and IBEXX_API_KEY otherwise.
    #[arg(long)]
    api_key_env: Option<String>,
    /// With `--provider anthropic`, how long the prompt cache is kept: 5m,
    /// 1h or off. Defaults to 1h for chat, where a person pauses between
    /// messages, and to 5m otherwise.
    #[arg(long)]
    cache: Option<Cache>,
    /// Effects that run without asking: read, write, network, irreversible.
    /// Defaults to `read` for run and `read,write` for climb.
    #[arg(long, value_delimiter = ',')]
    allow: Option<Vec<String>>,
    /// Approve everything that is not auto-allowed, without prompting.
    #[arg(long)]
    yes: bool,
    /// Token limit. For climb, the limit of each attempt.
    #[arg(long)]
    max_tokens: Option<u64>,
    /// Tool-call limit. For climb, the limit of each attempt.
    #[arg(long)]
    max_tool_calls: Option<u64>,
    #[arg(long, default_value_t = 50)]
    max_turns: usize,
    /// Shorten a long conversation once a request's prompt has passed this
    /// many tokens: the output of older tool calls is dropped, a line in its
    /// place says what it was for, and the latest turns stay word for word.
    /// See --shorten-by. 500000 unless set here or as `"shorten_at"` in your
    /// settings; 0 never shortens.
    #[arg(long)]
    shorten_at: Option<u64>,
    /// After a reply that changed files, run the agent's last test command
    /// again and show it the outcome under the change, so that it need not
    /// spend a reply on running it. Only a command that runs without asking.
    /// Also `"recheck": true` in your settings. Off unless set: not measured yet.
    #[arg(long)]
    recheck: bool,
    /// How to shorten: tools, where the output of older tool calls is
    /// dropped, a line in its place says what it was, and every message and
    /// reply stays word for word, with no model asked; or summary, where the
    /// model writes a summary of the older turns. Tools unless said
    /// otherwise: in one test run of two the agent kept the person's rules
    /// worse after a summary. With tools, a summary is written only when no
    /// output is left to drop and the conversation is still too long.
    #[arg(long)]
    shorten_by: Option<String>,
    /// Check edits with a language server, whatever the settings say. It is
    /// on unless turned off, so this only undoes `"diagnostics": false` for
    /// one run, or asks for it in a climb, where it is off.
    #[arg(long, conflicts_with = "no_diagnostics")]
    diagnostics: bool,
    /// Do not ask a language server what an edit broke. After each edit one
    /// on the PATH (rust-analyzer; basedpyright, pyright or ruff; the
    /// TypeScript server or vtsls; gopls; clangd) says what the edit
    /// brought, in the file and in the files that use it, and that is added
    /// to the edit's answer. A server that runs the project's own code, as
    /// rust-analyzer does with build scripts, starts only through the gate,
    /// as a command does: you are asked once, and can allow it for good in
    /// the project. `"diagnostics": false` in your settings turns all of it
    /// off everywhere. Off with --hide or --protect.
    #[arg(long)]
    no_diagnostics: bool,
    /// Give the agent the `delegate` tool: a helper that makes one change in
    /// a copy of the folder, whose changes come back when it is done, except
    /// files changed meanwhile, which are named and left as they are.
    /// `"delegate": true` in your settings turns it on everywhere. Off unless
    /// asked for, until a test shows that it helps. Not offered with --hide
    /// or --protect: a helper's copy would hold those paths.
    #[arg(long)]
    delegate: bool,
    /// A model to ask when the one before it fails in a way waiting might
    /// mend (a rate limit, an overload, a server fault, a broken connection)
    /// after its own retries. Same provider and key as --model. Repeatable,
    /// tried in order. `"fallback": [...]` in your settings sets the list.
    #[arg(long)]
    fallback: Vec<String>,
    /// A path the agent may not read or change. Repeatable. The agent's
    /// shell then runs in an OS sandbox that keeps the path from it, and so
    /// does a climb's scoring command, which runs what an attempt wrote.
    /// Where this machine has no sandbox the shell is switched off, because
    /// a command could read the path anyway, and a climb does not start.
    #[arg(long)]
    hide: Vec<String>,
    /// A path the agent may read but not change. Repeatable.
    #[arg(long)]
    protect: Vec<String>,
    /// Run the scoring and held-out commands, and an external agent, inside an
    /// OS sandbox, so code they run cannot read a hidden path or write a
    /// protected one: bubblewrap on Linux, sandbox-exec on macOS, and on
    /// Windows an account of its own, made once with `ibexx sandbox setup`.
    #[arg(long)]
    sandbox: bool,
    /// Use another agent's command line instead of the built-in agent, such
    /// as `pi -p "$IBEXX_PROMPT"`. The prompt is in `$IBEXX_PROMPT`. With
    /// climb it does each attempt, and Ibexx still scores, runs the held-out
    /// check and decides what is kept. With run it does the task after Ibexx
    /// took a save point, and `$IBEXX_CONTINUE` is set when --continue is
    /// given, so the command can pass on its own flag for carrying on, as in
    /// `claude -p "$IBEXX_PROMPT" ${IBEXX_CONTINUE:+--continue}`.
    #[arg(long = "agent")]
    agent_cmd: Option<String>,
    /// Seconds an external agent may run per attempt before it is killed.
    #[arg(long, default_value_t = 900)]
    agent_timeout: u64,
    /// A path outside the workspace that a sandboxed external agent may
    /// write, such as its own state directory. Repeatable.
    #[arg(long)]
    agent_writable: Vec<PathBuf>,
    /// A path outside the workspace that the sandboxed agent and scoring
    /// command must not see, such as held-out data kept elsewhere. The
    /// held-out command still sees it. Repeatable. Needs --sandbox.
    #[arg(long)]
    sandbox_hide: Vec<PathBuf>,
    /// An outside tool server (MCP) to start, as `name=command`, such as
    /// `files="npx -y @modelcontextprotocol/server-filesystem ."`. Its tools
    /// are asked about the way a shell command is, with the effect
    /// `irreversible`: a server can do anything its command can, so allowing
    /// `network` does not cover them. The command is started in the project
    /// folder, like one typed there, and reads what settings that folder
    /// holds for it. Or `name=address` for a server reached over HTTP at an
    /// `http://` or `https://` address. Repeatable. Not with --hide.
    #[arg(long)]
    mcp: Vec<String>,
    /// A header for every request to a tool server at an address, as
    /// `name=Header: value`, such as `relay=Authorization: Bearer
    /// ${RELAY_TOKEN}`. `${NAME}` is filled in from the environment by Ibexx
    /// (quote it so your shell leaves it alone), and that variable is kept
    /// from the agent's own commands. `"mcp_headers"` in your settings holds
    /// them for good. Sent over https only, or to this machine. Repeatable.
    #[arg(long)]
    mcp_header: Vec<String>,
    /// Leave the skills on disk out of this run. Without this the agent is
    /// told of every skill in your own skill folders and the project's,
    /// those of Claude Code, Codex and Antigravity among them, and reads one
    /// when the work calls for it. `ibexx skills` lists them.
    #[arg(long)]
    no_skills: bool,
    /// Give the agent the code map: a short map at the top of its prompt
    /// (the files the rest of the code uses most, their main definitions
    /// and lines), beside each message of yours a note on the names and
    /// files it mentions (where each is defined, which files use it, what
    /// changes with it), and the same line on a name it searches for. Off
    /// unless asked for: the map makes every request larger. `ibexx topo`
    /// shows the map, and `"topo": true` in your settings turns it on
    /// everywhere, the app included.
    #[arg(long, conflicts_with = "no_topo")]
    topo: bool,
    /// The code map with its four tools too: `topo`, `topo_impact`,
    /// `topo_analyze` and `topo_query` (what a change reaches, unused code,
    /// several look-ups in one call), for the agent and its helpers. They
    /// add to every request, and in tests no agent called one.
    /// `"topo_tools": true` in your settings does the same.
    #[arg(long, conflicts_with = "no_topo")]
    topo_tools: bool,
    /// Give the agent the `lookup` tool: it asks the project's language
    /// server where a name is defined, every place that uses it, or its
    /// type and documentation. Needs a server for the language on this
    /// machine (rust-analyzer, pyright, typescript-language-server, gopls
    /// and the like). Not measured yet, so off unless asked for.
    /// `"lookup": true` in your settings does the same.
    #[arg(long)]
    lookup: bool,
    /// Leave out the code map and its tools, whatever the settings say,
    /// for one run: the agent's, and the one consult agents have unless
    /// `"topo": false` is in your settings.
    #[arg(long)]
    no_topo: bool,
    /// Whether consult agents get the code map, from the settings file and
    /// --no-topo. Not a flag.
    #[arg(skip)]
    consult_map: bool,
    /// Give the agent the `script` tool: a short Python 3 script that calls
    /// its other tools, so several look-ups and their sifting take one turn,
    /// and only what the script prints comes back. Each call it makes is
    /// allowed or asked about as if the agent made it; the script itself is
    /// asked about as a shell command is. `"scripting": true` in your
    /// settings turns it on everywhere. Off unless asked for, until a test
    /// shows that it helps.
    #[arg(long)]
    scripting: bool,
    /// Whose skills are read, from the settings file. Not a flag.
    #[arg(skip)]
    skills_from: Option<Vec<String>>,
    /// More folders of skills, from the settings file. Not a flag.
    #[arg(skip)]
    skills_dirs: Vec<String>,
    /// The model that consult agents run on, at the same endpoint as
    /// --model. Left out, on Anthropic it is claude-haiku-5-5, which found
    /// the same answers as a larger model in our tests at a fraction of the
    /// cost, and elsewhere it is --model.
    #[arg(long)]
    consult_model: Option<String>,
    /// The model that does web searches and reads pages. Left out, it is
    /// claude-haiku-5-5, which did lookups as well as a larger model in our
    /// tests at a quarter of the cost. With --provider anthropic only.
    #[arg(long)]
    web_model: Option<String>,
    /// How hard the model thinks before it answers: low, medium, high, xhigh
    /// or max. More is slower and costs more. Left out, the provider's
    /// default, which for Opus 5.5 and Haiku 5.5 is medium. Sent to an
    /// OpenAI-style endpoint as `reasoning_effort`.
    #[arg(long)]
    effort: Option<String>,
    /// The model planning turns run on (`/plan first` in a chat), when it is
    /// not --model: say a larger one to lay out the work and a cheaper one
    /// to do it. The same provider and endpoint as --model.
    #[arg(long)]
    plan_model: Option<String>,
}

/// The words `--effort` takes.
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

impl AgentArgs {
    /// Fill in from the person's settings what no flag said.
    fn settle(&mut self, set: &Settings, climb: bool) {
        if self.allow.is_none() {
            self.allow = set.allow.clone();
            // a climb tries changes, so it can always make them. a file that
            // allowed only reads left every attempt declined, and the climb
            // ended with nothing kept and no word of why.
            if let (true, Some(allow)) = (climb, &mut self.allow) {
                for needed in ["read", "write"] {
                    if !allow.iter().any(|effect| effect == needed) {
                        allow.push(needed.to_string());
                    }
                }
            }
        }
        // `--mcp none`: no tool servers this time, whatever the file lists
        let none = self.mcp.iter().any(|spec| spec.trim() == "none");
        if none {
            self.mcp.clear();
        }
        self.shorten_at = self.shorten_at.or(set.shorten_at);
        self.recheck = self.recheck || set.recheck == Some(true);
        self.shorten_by = self.shorten_by.take().or_else(|| set.shorten_by.clone());
        // off unless asked for: by --topo this time, or in the settings
        // file, which --no-topo undoes for one run
        self.topo_tools = !self.no_topo && (self.topo_tools || set.topo_tools.unwrap_or(false));
        // a consult agent has the map unless the map is turned off
        self.consult_map = !self.no_topo && settings::consult_map(set.topo);
        // the tools come with the map
        self.topo = !self.no_topo && (self.topo || self.topo_tools || settings::topo_on(set.topo));
        self.scripting |= set.scripting.unwrap_or(false);
        self.lookup |= set.lookup.unwrap_or(false);
        let asked = match (self.diagnostics, self.no_diagnostics) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        };
        // a script's replies were written before any server spoke, and a
        // climb's attempts are scored: neither is checked unless asked
        let quiet = climb || self.script.is_some() || self.agent_cmd.is_some();
        self.diagnostics = settings::diagnostics_on(asked, set.diagnostics, quiet);
        self.delegate |= set.delegate.unwrap_or(false);
        if self.fallback.is_empty() {
            self.fallback = set.fallback.clone();
        }
        self.skills_from = set.skills_from.clone();
        self.skills_dirs = set.skills_dirs.clone();
        // a script, or another agent's command, brings its own model and tools
        if self.script.is_some() || self.agent_cmd.is_some() {
            return;
        }
        // which API to speak and where it lives belong together, and so does
        // the key that is sent there. they come from the file only when the
        // command line names neither: a flag for one must never be paired
        // with the file's other.
        if self.provider.is_none() && self.base_url.is_none() {
            self.provider = set.provider.clone();
            self.base_url = set.base_url.clone();
            let or_set = |given: &mut Option<String>, kept: &Option<String>| {
                if given.is_none() {
                    *given = kept.clone();
                }
            };
            or_set(&mut self.model, &set.model);
            or_set(&mut self.api_key_env, &set.api_key_env);
            // the helper models are models of that endpoint. with another
            // one named for this run they were sent there all the same, and
            // the run failed with nothing on the command line to leave them out.
            or_set(&mut self.web_model, &set.web_model);
            or_set(&mut self.consult_model, &set.consult_model);
            or_set(&mut self.effort, &set.effort);
            or_set(&mut self.plan_model, &set.plan_model);
        }
        // a person with only an Anthropic key set runs on Claude, as in the
        // other harnesses, and is not handed a list of flags to give. a model
        // named for another endpoint is not sent there
        let anthropic_key =
            std::env::var("ANTHROPIC_API_KEY").is_ok_and(|key| !key.trim().is_empty());
        if self.provider.is_none()
            && self.base_url.is_none()
            && self.api_key_env.is_none()
            && anthropic_key
            && self
                .model
                .as_deref()
                .is_none_or(|name| name.starts_with("claude"))
        {
            self.provider = Some("anthropic".to_string());
        }
        if self.provider.as_deref() == Some("anthropic") {
            self.model
                .get_or_insert_with(|| Anthropic::DEFAULT_MODEL.to_string());
            // a gateway in front of Anthropic's API, named the way other tools name it
            if self.base_url.is_none() {
                self.base_url = std::env::var("ANTHROPIC_BASE_URL")
                    .ok()
                    .filter(|url| !url.trim().is_empty());
            }
        }
        // Gemini is an OpenAI-style endpoint at a known address, with its own key
        if self.provider.as_deref() == Some("gemini") {
            self.base_url
                .get_or_insert_with(|| ibexx::model::GEMINI_URL.to_string());
            self.api_key_env
                .get_or_insert_with(|| "GEMINI_API_KEY".to_string());
        }
        if !none && self.mcp.is_empty() && !set.mcp.is_empty() {
            if self.hide.is_empty() {
                self.mcp = set.mcp.clone();
            } else {
                // a run with a hidden path takes no tool server. refused for
                // the file's servers, such a run could not be started at all.
                eprintln!(
                    "ibexx: the tool servers in your settings are left out of this run, because a path is hidden from the agent."
                );
            }
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the agent on a task.
    Run {
        task: String,
        /// Carry on the latest conversation in this workspace: the task is
        /// sent as its next message, with everything said so far still in view.
        #[arg(long = "continue")]
        carry_on: bool,
        /// Carry on a session you pick: its number in `ibexx sessions`, or its name.
        #[arg(long)]
        session: Option<String>,
        /// Plan only: the agent reads, lays out what it would do, and changes
        /// and runs nothing. `ibexx run --continue "go ahead"` starts the work.
        #[arg(long)]
        plan_first: bool,
        /// Keep going until this command exits 0. It runs in the folder each
        /// time the agent finishes; when it fails, its output goes back to the
        /// agent for another round. Your own command, such as `cargo test`.
        /// Repeatable, run in order. `--until auto` takes the checks this kind
        /// of project comes with (`cargo test`, `go test ./...`, the test and
        /// typecheck scripts of package.json, pytest) and says which it took.
        /// A round that breaks a check which passed before it is undone.
        #[arg(long)]
        until: Vec<String>,
        /// Once the --until checks pass, a fresh reviewer that has not seen
        /// the conversation reads the task and the changes and answers PASS or
        /// FAIL. A FAIL goes back to the agent for another round.
        #[arg(long)]
        review: bool,
        /// The most rounds for --until and --review: the first piece of work
        /// and each try after a failure.
        #[arg(long)]
        rounds: Option<usize>,
        /// Go on with this model when the same check, or the reviewer, fails
        /// two rounds in a row. Same provider and key as --model.
        #[arg(long)]
        escalate: Option<String>,
        /// Seconds one --until check may run before it counts as failed:
        /// 600 unless said.
        #[arg(long)]
        until_timeout: Option<u64>,
        #[command(flatten)]
        agent: AgentArgs,
    },
    /// Talk with the agent, one message per line. A line typed while it is
    /// working reaches it at its next step, so you can change direction
    /// without waiting for it to finish.
    Chat {
        /// Pick up the latest conversation in this workspace.
        #[arg(long = "continue")]
        carry_on: bool,
        /// Pick up a session you choose: its number in `ibexx sessions`, or its name.
        #[arg(long)]
        session: Option<String>,
        #[command(flatten)]
        agent: AgentArgs,
    },
    /// Hill-climb: try a change, score it, keep it only if the score improves.
    Climb {
        task: String,
        /// Command that prints the score as a number on its last line of output.
        #[arg(long, required_unless_present = "judge")]
        score: Option<String>,
        /// For a goal that has no number, in place of --score: after each
        /// attempt a fresh reviewer, which has not seen the attempt's work
        /// and can only read, compares it with the best version so far. It
        /// is asked twice, with the two versions the other way round, and
        /// the attempt is kept only when both answers name it. Before the
        /// first attempt it is shown the starting version against itself,
        /// and the climb does not start if it calls one of the two better.
        /// The reviewer runs on the model of the attempts and what it uses
        /// counts against the same limits. Whether a climb judged this way
        /// ends better than one round of work has not been measured.
        #[arg(long, conflicts_with_all = ["score", "holdout", "holdout_gate", "goal", "min_delta", "repeat", "noise_runs", "target", "score_timeout", "parallel"])]
        judge: bool,
        /// A second scoring command the agent never sees. It is measured at
        /// the start and for each kept attempt, and reported at the end. The
        /// version you are handed is the best one whose held-out score
        /// improved too: a gain it does not show is not handed over.
        #[arg(long)]
        holdout: Option<String>,
        /// Whether a higher or a lower score is better: max or min.
        #[arg(long, default_value = "max")]
        goal: String,
        /// How many attempts to make.
        #[arg(long, default_value_t = 8)]
        attempts: usize,
        /// Keep an attempt only if it beats the best score by more than this.
        #[arg(long, default_value_t = 0.0)]
        min_delta: f64,
        /// Run each scoring command this many times and use the median.
        #[arg(long, default_value_t = 1)]
        repeat: usize,
        /// Score the unchanged start this many times first, to learn how far
        /// the score moves when nothing changed. An attempt is then kept only
        /// if it beats the best by more than that spread (or --min-delta,
        /// whichever is more). 1 skips it, for a slow scoring command.
        #[arg(long, default_value_t = 3)]
        noise_runs: usize,
        /// Stop after this many attempts in a row that were not kept. With
        /// --judge they count only once a version has been kept: a climb
        /// that has nothing yet goes on to its last attempt.
        #[arg(long)]
        patience: Option<usize>,
        /// Stop as soon as the score is at least this good.
        #[arg(long)]
        target: Option<f64>,
        /// Seconds a scoring command may run before it is killed.
        #[arg(long, default_value_t = 600)]
        score_timeout: u64,
        /// Token limit for the whole climb.
        #[arg(long)]
        climb_max_tokens: Option<u64>,
        /// Tool-call limit for the whole climb.
        #[arg(long)]
        climb_max_tool_calls: Option<u64>,
        /// Seconds the whole climb may take. No attempt starts after that, and
        /// an outside agent that is still running is stopped and its work so
        /// far is scored.
        #[arg(long)]
        climb_max_seconds: Option<u64>,
        /// Carry on the latest climb in this workspace if it was cut off
        /// before it finished. Give the same task and options again. It goes
        /// on from the best version on record at the next attempt number; the
        /// time and allowance limits count from now.
        #[arg(long)]
        resume: bool,
        /// Start every attempt from nothing, as before 0.9.7. Without this
        /// the agent carries one conversation through the climb: it is told
        /// what became of its last attempt and goes on from there, the climb
        /// ends when it sees nothing left to try, and --patience is 2 unless
        /// set (0 for no such limit). Attempts made side by side
        /// (--parallel) and another agent's (--agent) always start from
        /// nothing.
        #[arg(long)]
        fresh: bool,
        /// Throw an attempt away when the held-out check does not improve
        /// with it. Without this the attempt is kept and an earlier version
        /// is handed back at the end. With it the agent learns one thing per
        /// attempt about the held-out check: that it did not improve. Needs
        /// --holdout.
        #[arg(long)]
        holdout_gate: bool,
        /// Leave the `attempts` tool out: the agent then has one line on
        /// each earlier attempt and cannot read one whole. The attempts are
        /// still written out for you. For telling what the tool is worth.
        #[arg(long)]
        no_attempts: bool,
        /// Try this many changes at the same time in each round. Every one
        /// starts from the best version so far, in a copy of the folder of
        /// its own; they are then scored one at a time and the best that
        /// beats the best score is kept. Sooner done, for the same number of
        /// attempts, but a round keeps one change at most.
        #[arg(long, default_value_t = 1)]
        parallel: usize,
        #[command(flatten)]
        agent: AgentArgs,
    },
    /// Take a save point of the workspace and print its id.
    Snapshot,
    /// Make the workspace match a save point.
    Restore { id: String },
    /// Sign in with an account instead of an API key. `ibexx login chatgpt`
    /// opens ChatGPT's sign-in page in the browser, so requests can run on
    /// that ChatGPT plan.
    Login { provider: String },
    /// Forget a sign-in on this machine and tell the provider it is over.
    Logout { provider: String },
    /// Set up or remove the sandbox. On Windows sandboxed commands run as a
    /// local account of their own, made once with `ibexx sandbox setup`
    /// (Windows asks for admin rights) and taken away with `ibexx sandbox
    /// remove`. Linux and macOS need nothing set up.
    Sandbox {
        #[command(subcommand)]
        action: SandboxCmd,
    },
    /// Write a save point out as a new, separate workspace.
    Fork { id: String, dest: PathBuf },
    /// Show what changed in the files since the latest session started,
    /// line by line.
    Diff {
        /// Only this file.
        path: Option<String>,
        /// Compare with this save point instead: an id, or the start of one.
        #[arg(long)]
        since: Option<String>,
    },
    /// Put the workspace back to how it was before the last run changed it.
    /// What is there now is kept as a save point first.
    Undo {
        /// Only revert the most recent step that changed something.
        #[arg(long)]
        last: bool,
        /// Go back to where the whole conversation began, however many runs
        /// carried it on, and whatever was done in the folder in between.
        #[arg(long, conflicts_with = "last")]
        all: bool,
    },
    /// List the sessions in this workspace that can be carried on, the one
    /// worked in most recently first.
    Sessions,
    /// Show the settings file: where it is and what it sets.
    Settings,
    /// List what you allowed for good in this project, by answering "always"
    /// when asked. With --forget, take one back.
    Allowed {
        /// The number of the entry to forget, as the list shows it.
        #[arg(long)]
        forget: Option<usize>,
    },
    /// List the skills the agent can load here: yours and the project's,
    /// from the folders of Ibexx, Claude Code, Codex and Antigravity.
    Skills,
    /// Show a map of the code: the files the rest of the code uses most,
    /// each with its main definitions. The agent gets the same map with
    /// --topo, or with `"topo": true` in your settings.
    Topo {
        /// Where this function, type or class is defined and which files use it.
        #[arg(long, conflicts_with = "file")]
        name: Option<String>,
        /// What this file defines, which files it uses and which use it.
        #[arg(long)]
        file: Option<String>,
        /// How many files the overview shows.
        #[arg(long, default_value_t = ibexx::topo::DEFAULT_LIMIT)]
        limit: usize,
        /// Print the best ranked files and the links among them as JSON:
        /// what the app draws its picture of the map from.
        #[arg(long, hide = true, conflicts_with_all = ["name", "file"])]
        graph: bool,
        /// With --file, as JSON: what the map holds on that file, as the
        /// app shows it beside its picture.
        #[arg(long, hide = true, requires = "file", conflicts_with = "name")]
        facts: bool,
        /// With --file, as JSON: the chain of links from that file to this one.
        #[arg(long, hide = true, requires = "file", conflicts_with = "name")]
        trace: Option<String>,
        /// With --file, as JSON: the files a change to it reaches, step by step.
        #[arg(long, hide = true, requires = "file", conflicts_with = "name")]
        reach: bool,
    },
    /// List the notes kept from earlier sessions in this project, which the
    /// agent saved with your yes. With --forget, take one away.
    Memory {
        /// The number of the note to forget, as the list shows it.
        #[arg(long)]
        forget: Option<usize>,
    },
    /// Put the latest release in the place of this program, checked against
    /// the release's checksums. Ibexx says once a day when one is out;
    /// `"update_check": false` in your settings stops that.
    Update,
    /// Show what a session did. Defaults to the latest session.
    Log {
        /// The session to show: its number in `ibexx sessions`, or its name.
        #[arg(long, conflicts_with = "climb")]
        session: Option<String>,
        /// Show the latest climb instead: one line per attempt.
        #[arg(long)]
        climb: bool,
        /// Show where the work stands instead: the agent's goal and steps,
        /// held against what the session shows happened.
        #[arg(long, conflicts_with = "climb")]
        plan: bool,
    },
}

#[derive(Subcommand)]
enum SandboxCmd {
    /// Make the account sandboxed commands run as.
    Setup {
        /// The part that runs with admin rights.
        #[arg(long, hide = true)]
        admin: bool,
    },
    /// Take away the account and every permission Ibexx gave it.
    Remove {
        #[arg(long, hide = true)]
        admin: bool,
    },
}

fn main() {
    // started by the sandbox on Windows to run one command as its account
    if let Some(code) = Sandbox::launched() {
        std::process::exit(code);
    }
    let result = real_main();
    // background jobs and language servers end with the program that started them
    ibexx::jobs::end_all();
    ibexx::lsp::end_all();
    if let Err(error) = result {
        eprintln!("ibexx: {error:#}");
        std::process::exit(1);
    }
}

/// Leave with `code`, ending the background jobs first.
fn leave(code: i32) -> ! {
    ibexx::jobs::end_all();
    ibexx::lsp::end_all();
    std::process::exit(code)
}

/// Everything needed to start agents for one command.
#[derive(Clone)]
struct Setup {
    model: Arc<dyn Model>,
    /// the model's name, where one was named: not for a script or another agent
    model_name: Option<String>,
    /// the code map at the top of the prompt, and its notes beside messages
    code_map: bool,
    policy: Policy,
    tools: Registry,
    rules: PathRules,
    /// the OS sandbox the agent's shell runs in, when a path is hidden
    sandbox: Option<Sandbox>,
    max_turns: usize,
    shorten_at: Option<u64>,
    /// run the agent's last check again after its changes
    recheck: bool,
    shorten_by: ShortenBy,
    /// the language servers that say what an edit broke, when asked for
    diagnostics: Option<Arc<ibexx::lsp::Lsp>>,
    /// what the person allowed for good in this project
    allowed: Arc<Allowed>,
    /// what `/name` stands for in a chat: the person's commands, and the skills
    own: Arc<Own>,
    /// the model planning turns run on, when another was named
    plan_model: Option<Arc<dyn Model>>,
    /// the person's hooks, from the settings file, checked
    hooks: std::collections::BTreeMap<String, Vec<ibexx::hooks::Group>>,
}

/// The person's slash commands and the skills, each of which `/name` can call.
#[derive(Default)]
struct Own {
    commands: Vec<commands::Command>,
    skills: Vec<skills::Skill>,
}

impl Own {
    fn message_for(&self, line: &str) -> Option<String> {
        // the chat's own commands keep their names, whatever a skill is called
        if !matches!(typed_line(line), Typed::Words | Typed::NoSuch(_)) {
            return None;
        }
        commands::message_for(line, &self.commands, &self.skills)
    }

    /// The lines `/help` adds for them.
    fn help(&self) -> String {
        let mut lines = Vec::new();
        for command in &self.commands {
            lines.push(format!(
                "  /{:<11} {} ({})",
                command.name, command.description, command.from
            ));
        }
        if !self.skills.is_empty() {
            lines.push(format!(
                "  /<skill>     ask the agent to use one of the {} skills `ibexx skills` lists",
                self.skills.len()
            ));
        }
        if lines.is_empty() {
            return "Your own commands are markdown files in ~/.ibexx/commands, ~/.claude/commands, ~/.codex/prompts or .claude/commands.".to_string();
        }
        format!(
            "Your own commands, sent to the agent:\n{}",
            lines.join("\n")
        )
    }
}

/// Another model by `name` on the provider, address and key of --model:
/// for a helper, a fallback, a reviewer or a stronger model to go on with.
/// `None` where no other model can be asked that way.
fn same_endpoint(
    args: &AgentArgs,
    default_cache: Cache,
    name: &str,
    effort: Option<String>,
) -> Option<Arc<dyn Model>> {
    let key = |default: &str| std::env::var(args.api_key_env.as_deref().unwrap_or(default)).ok();
    match (args.provider.as_deref(), &args.base_url) {
        (Some("anthropic"), url) => {
            let mut other = Anthropic::new(
                url.as_deref().unwrap_or(Anthropic::DEFAULT_URL),
                name,
                key("ANTHROPIC_API_KEY"),
                args.cache.unwrap_or(default_cache),
            );
            other.effort = effort;
            Some(Arc::new(other))
        }
        // the plan's other models, on the same sign-in
        (Some("chatgpt"), _) => {
            let mut other = ChatGpt::new(name, auth::auth_file().ok()?);
            other.effort = effort;
            Some(Arc::new(other))
        }
        (_, Some(url)) => {
            let mut other = OpenAiCompat::new(url.clone(), name, key("IBEXX_API_KEY"));
            other.effort = effort;
            Some(Arc::new(other))
        }
        _ => None,
    }
}

fn setup(
    args: &AgentArgs,
    workspace: &Path,
    default_allow: &[Effect],
    default_cache: Cache,
) -> Result<Setup> {
    let provider = args.provider.as_deref();
    if !matches!(
        provider,
        None | Some("anthropic" | "openai-compat" | "gemini" | "chatgpt")
    ) {
        bail!("--provider takes anthropic, chatgpt, gemini or openai-compat");
    }
    // Gemini's and ChatGPT's own words for effort stop at xhigh, and only
    // some of Gemini's models take that
    let short_of_max = match provider {
        Some("gemini") => Some("Gemini"),
        Some("chatgpt") => Some("ChatGPT"),
        _ => None,
    };
    if let (Some(name), Some("max")) = (short_of_max, args.effort.as_deref()) {
        bail!("{name} takes --effort low, medium, high or xhigh, not max");
    }
    if args.cache.is_some() && provider != Some("anthropic") {
        bail!("--cache works with --provider anthropic only");
    }
    if args.web_model.is_some() && provider != Some("anthropic") {
        bail!("--web-model works with --provider anthropic only");
    }
    if let Some(effort) = &args.effort {
        if !EFFORTS.contains(&effort.as_str()) {
            bail!("--effort takes {}, got `{effort}`", EFFORTS.join(", "));
        }
    }
    let key = |default: &str| std::env::var(args.api_key_env.as_deref().unwrap_or(default)).ok();
    // a variable of the person's naming holds a key as much as the usual ones do
    if let Some(name) = &args.api_key_env {
        ibexx::tools::hide_key_var(name);
    }
    let model: Arc<dyn Model> = match (&args.script, provider, &args.base_url, &args.model) {
        // an external agent brings its own model; this one is never called.
        _ if args.agent_cmd.is_some() => Arc::new(ScriptedModel::new(Vec::new())),
        (Some(path), ..) => Arc::new(ScriptedModel::from_file(path)?),
        (None, Some("anthropic"), url, Some(name)) => {
            let Some(key) = key("ANTHROPIC_API_KEY") else {
                bail!(
                    "no API key: set {}",
                    args.api_key_env.as_deref().unwrap_or("ANTHROPIC_API_KEY")
                );
            };
            let mut model = Anthropic::new(
                url.as_deref().unwrap_or(Anthropic::DEFAULT_URL),
                name.clone(),
                Some(key),
                args.cache.unwrap_or(default_cache),
            );
            // for checking the harness itself, see `Anthropic::strict_history`
            model.strict_history = std::env::var_os("IBEXX_STRICT_HISTORY").is_some();
            // lookups go to the small model unless another is named. only
            // against Anthropic's own address, where that model is known to exist.
            model.web_model = args.web_model.clone().or_else(|| {
                (url.is_none() && name != Anthropic::LOOKUP_MODEL)
                    .then(|| Anthropic::LOOKUP_MODEL.to_string())
            });
            model.effort = args.effort.clone();
            Arc::new(model)
        }
        (None, Some("chatgpt"), None, Some(name)) => {
            let file = auth::auth_file()?;
            if !auth::load(&file)?.is_some_and(|account| account.signed_in()) {
                bail!("not signed in: run `ibexx login chatgpt`");
            }
            let mut model = ChatGpt::new(name.clone(), file);
            model.effort = args.effort.clone();
            Arc::new(model)
        }
        (None, Some("chatgpt"), Some(_), _) => {
            bail!("--provider chatgpt has one address and takes no --base-url")
        }
        (None, _, Some(url), Some(name)) => {
            let mut model = OpenAiCompat::new(url.clone(), name.clone(), key("IBEXX_API_KEY"));
            model.effort = args.effort.clone();
            Arc::new(model)
        }
        _ => bail!(
            "no model to run on. Set ANTHROPIC_API_KEY to run on Claude ({}), or give --base-url and --model for any OpenAI-style endpoint (its key in IBEXX_API_KEY), or --provider gemini or chatgpt with --model. `ibexx settings` shows how to keep the choice",
            Anthropic::DEFAULT_MODEL
        ),
    };
    // another model of the same endpoint, for one job: planning turns, helpers.
    // the effort is the job's: a helper reads and reports, and takes none
    let same_endpoint =
        |name: &str, effort: Option<String>| same_endpoint(args, default_cache, name, effort);
    // models to ask when this one keeps failing in a way waiting might mend
    let model: Arc<dyn Model> = if args.fallback.is_empty()
        || args.script.is_some()
        || args.agent_cmd.is_some()
    {
        model
    } else {
        let mut chain = vec![(
            args.model
                .clone()
                .unwrap_or_else(|| "the model".to_string()),
            model,
        )];
        for name in &args.fallback {
            // the app names a model with its provider in front. one of this
            // run's provider is asked by its own name; one of another cannot
            // be asked on this run's key, and is left out with a word
            let ours = match provider {
                Some("anthropic") => "anthropic",
                Some("chatgpt") => "chatgpt",
                Some("gemini") => "gemini",
                _ => "other",
            };
            let name = match name.split_once(':') {
                Some((named, own)) if named == ours => own,
                Some((named, _))
                    if ["anthropic", "chatgpt", "gemini", "other"].contains(&named) =>
                {
                    eprintln!("ibexx: the fallback model {name} is another provider's than this run's, and is left out");
                    continue;
                }
                _ => name.as_str(),
            };
            let other = same_endpoint(name, args.effort.clone()).ok_or_else(|| {
                anyhow!("--fallback {name}: a fallback model is asked on the same provider as --model, and none is set up")
            })?;
            chain.push((name.to_string(), other));
        }
        Arc::new(
            ibexx::model::Fallback::new(chain).on_switch(Box::new(|from, to, why| {
                eprintln!("ibexx: {from} failed ({why}); {to} answers instead");
            })),
        )
    };
    // a script or another agent's command brings its own model
    let plan_model = args
        .plan_model
        .as_deref()
        .filter(|_| args.script.is_none() && args.agent_cmd.is_none())
        .and_then(|name| same_endpoint(name, args.effort.clone()));
    // the person's hooks, checked now: a hook for an event there is not, or
    // of a kind that does not run here, is said before any work starts
    let hooks = settings::load(home::dir().as_deref())?.hooks;
    ibexx::hooks::Hooks::new(&hooks, workspace, "")
        .context("in the hooks of your settings file")?;
    let effects = match &args.allow {
        Some(names) => names
            .iter()
            .map(|s| s.parse::<Effect>().map_err(|e| anyhow!(e)))
            .collect::<Result<Vec<_>>>()?,
        None => default_allow.to_vec(),
    };
    // what the person allowed for good here is looked at before they are asked again
    let allowed = Arc::new(Allowed::for_workspace(home::dir().as_deref(), workspace)?);
    let mut policy = Policy::allowing(effects).with_allowed(allowed.clone());
    if args.yes {
        policy = policy.with_approver(Arc::new(|_, _, _| true));
    } else if io::stdin().is_terminal() {
        policy = policy.with_approver(prompt_approver(allowed.clone()));
    }
    let rules = PathRules::new(workspace, &args.hide, &args.protect)?;
    let mut tools = Registry::builtin();
    // with a path hidden, a shell command could read it. the shell then runs
    // in the OS sandbox where this machine has one, and is off where not.
    let mut shell_sandbox = None;
    if rules.has_hidden() {
        if args.agent_cmd.is_some() {
            // an outside agent brings its own tools
            tools.remove("shell");
        } else if let Some(sandbox) = rules.shell_sandbox(workspace) {
            eprintln!(
                "ibexx: the shell runs inside {} for this run, so a command cannot read the hidden paths.",
                Sandbox::backend()
            );
            shell_sandbox = Some(sandbox);
        } else if tools.remove("shell") {
            eprintln!(
                "ibexx: the shell tool is off for this run, because a shell command could read the hidden paths{}.",
                if cfg!(windows) {
                    "; run `ibexx sandbox setup` once to hold it in a sandbox account"
                } else {
                    " and bubblewrap is not installed to hold it in"
                }
            );
        }
    }
    let mut servers = Vec::new();
    for spec in &args.mcp {
        let (name, command) = spec
            .split_once('=')
            .map(|(name, command)| (name.trim(), command.trim()))
            .filter(|(name, command)| !name.is_empty() && !command.is_empty())
            .ok_or_else(|| anyhow!("--mcp takes name=command, got `{spec}`"))?;
        if rules.has_hidden() {
            // Same reason the shell tool is switched off above.
            bail!("--mcp cannot be used with --hide, because an outside tool server could read the hidden paths");
        }
        servers.push((name, command));
    }
    for spec in &args.mcp_header {
        let named = spec.split_once('=').map(|(name, _)| name.trim());
        if !servers.iter().any(|(name, _)| Some(*name) == named) {
            bail!("--mcp-header takes name=Header: value for a server given with --mcp or in your settings, got `{spec}`");
        }
    }
    let kept = settings::load(home::dir().as_deref())?;
    let look = |name: &str| std::env::var(name).ok();
    let none_kept = Default::default();
    let mut with_headers = Vec::new();
    for (name, command) in &servers {
        // the headers kept in the settings go to the address kept with
        // them. a server of the same name given another address this time
        // does not get them: a token would go to a place it was not kept for
        let as_kept = kept.mcp.iter().any(|spec| {
            spec.split_once('=')
                .is_some_and(|(n, c)| n.trim() == *name && c.trim() == *command)
        });
        if !as_kept && kept.mcp_headers.contains_key(*name) {
            eprintln!("ibexx: the headers kept for the tool server `{name}` are for the address in your settings, and are not sent to this one. Give them with --mcp-header if they are meant for it.");
        }
        let kept_headers = if as_kept {
            &kept.mcp_headers
        } else {
            &none_kept
        };
        let headers = mcp::headers_for(name, kept_headers, &args.mcp_header, &look)?;
        with_headers.push((*name, *command, headers));
    }
    // started side by side, and taken in the order they were given
    for started in mcp::start_all_with(&with_headers, workspace) {
        for tool in mcp::tools_of(&started?, Effect::Irreversible)? {
            tools.register(tool);
        }
    }
    // the skills on disk: one tool that names them, and reads one when asked
    let mut own = Own {
        commands: commands::find(
            workspace,
            home::dir().as_deref(),
            home::person().as_deref(),
            &COMMANDS,
        ),
        skills: Vec::new(),
    };
    if !args.no_skills {
        let only = args
            .skills_from
            .as_deref()
            .map(skills::sources)
            .transpose()?;
        let extra: Vec<PathBuf> = args.skills_dirs.iter().map(PathBuf::from).collect();
        let found = skills::find_with(
            workspace,
            home::dir().as_deref(),
            home::person().as_deref(),
            only.as_deref(),
            &extra,
        );
        own.skills = found.clone();
        skills::register(&mut tools, &rules, found);
    }
    // a script can do what a shell command can, so it is there only where
    // the shell is: not with a hidden path and no sandbox to hold it
    if args.scripting && tools.get("shell").is_some() {
        tools.register(Arc::new(ibexx::script::ScriptTool));
    }
    // it keeps out of hidden paths as the file tools do, so it stays with --hide
    if args.topo_tools {
        ibexx::topo::register(&mut tools);
    }
    // a language server reads every file: the tool refuses while one is hidden
    if args.lookup {
        ibexx::nav::register(&mut tools);
    }
    // searching the web and reading a page, where the model's provider can
    web::register(&mut tools, &model);
    // consult agents: helpers that read and report. on Anthropic's own
    // address they run on the small model unless another is named: in our
    // tests it found the same answers, and a consult agent reads a lot.
    let consult_model = args.consult_model.clone().or_else(|| {
        let ours = provider == Some("anthropic") && args.base_url.is_none();
        let small = args.model.as_deref() == Some(Anthropic::LOOKUP_MODEL);
        (ours && args.script.is_none() && !small).then(|| Anthropic::LOOKUP_MODEL.to_string())
    });
    match &consult_model {
        None => consult::register(&mut tools, &model, None, args.topo_tools, args.consult_map),
        Some(name) => {
            // helpers read and report: the effort of the main model is not theirs
            match same_endpoint(name, None) {
                Some(helper) => consult::register(
                    &mut tools,
                    &helper,
                    Some(name.clone()),
                    args.topo_tools,
                    args.consult_map,
                ),
                None => {
                    consult::register(&mut tools, &model, None, args.topo_tools, args.consult_map)
                }
            }
        }
    }
    // helpers that change things, in copies of the folder, on the main model
    // not with a path kept out of reach: every call would be refused
    if args.delegate && rules.is_empty() {
        ibexx::delegate::register(&mut tools, &model, None, args.topo_tools);
    }
    // the servers this kind of project will want are started now, behind
    // the work, so the first edit finds one up
    // not with a path kept out of reach: a server reads the whole folder,
    // and one that runs the project's code could write anywhere in it
    let diagnostics = (args.diagnostics && rules.is_empty()).then(ibexx::lsp::shared);
    if let Some(lsp) = &diagnostics {
        // nobody is asked anything yet: a server that runs the project's
        // code starts now only where the gate already lets it
        lsp.warm(workspace, Some(&ibexx::agent::permit_of(&policy, None)));
    }
    Ok(Setup {
        model,
        model_name: args
            .model
            .clone()
            .filter(|_| args.script.is_none() && args.agent_cmd.is_none()),
        policy,
        tools,
        rules,
        sandbox: shell_sandbox,
        max_turns: args.max_turns,
        // settled with the settings file already; on unless turned off
        shorten_at: settings::shorten_at(args.shorten_at, None),
        recheck: args.recheck,
        diagnostics,
        shorten_by: match &args.shorten_by {
            Some(word) => word.parse().map_err(|said: String| anyhow!(said))?,
            None => ShortenBy::default(),
        },
        allowed,
        own: Arc::new(own),
        plan_model,
        code_map: args.topo,
        hooks,
    })
}

/// Create a session directory and an agent that logs into it. With a store,
/// the agent takes its own save points; a climb passes none, because it
/// already holds a save point of every version it starts an attempt from.
fn start_session(
    setup: &Setup,
    workspace: &Path,
    store: Option<&Arc<Store>>,
    budget: Budget,
) -> Result<(Agent, PathBuf)> {
    let session_dir = new_session(workspace)?;
    let agent = session_in(setup, workspace, store, budget, &session_dir)?;
    Ok((agent, session_dir))
}

/// An agent that logs into an existing session directory.
fn session_in(
    setup: &Setup,
    workspace: &Path,
    store: Option<&Arc<Store>>,
    budget: Budget,
    session_dir: &Path,
) -> Result<Agent> {
    let log = Arc::new(EventLog::open(session_dir.join("events.jsonl"))?);
    // which model the turns from here ran on. without it a session of the
    // command line, opened in the app, had a cost nobody could work out
    if let Some(name) = &setup.model_name {
        log.append(Event::Model { name: name.clone() })?;
    }
    let inbox = session_dir.join("inbox");
    // Made if missing, and left alone if a note is already waiting in it.
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&inbox)?;
    Ok(Agent {
        budget,
        store: store.cloned(),
        inbox: Some(inbox),
        max_turns: setup.max_turns,
        stop: Some(ibexx::interrupt::flag()),
        shorten_at: setup.shorten_at,
        recheck: setup.recheck,
        shorten_by: setup.shorten_by,
        plan_model: setup.plan_model.clone(),
        code_map: setup.code_map,
        hooks: ibexx::hooks::Hooks::new(
            &setup.hooks,
            workspace,
            &session_dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )?
        .map(Arc::new),
        standing: Some(standing::load(workspace, home::dir().as_deref())),
        ..Agent::new(
            setup.model.clone(),
            setup.tools.clone(),
            setup.policy.clone(),
            log,
            // the flag Ctrl-C sets once a climb takes it: a model call or a
            // command under way then ends too. never set outside a climb.
            // the data of the folder the session belongs to: an attempt in a
            // copy keeps its helpers' records with the folder's own
            ToolCtx::new(workspace)
                .with_data(
                    session_dir
                        .parent()
                        .and_then(Path::parent)
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| home::project_data(workspace)),
                )
                .with_rules(setup.rules.clone())
                .with_sandbox(setup.sandbox.clone())
                .with_diagnostics(setup.diagnostics.clone())
                .with_stop(ibexx::interrupt::flag()),
        )
    })
}

/// One attempt of a climb by Ibexx's own agent, and what it came to.
fn run_attempt(
    mut agent: Agent,
    session_dir: &Path,
    budget: &Budget,
    total: &Budget,
    deadline: Option<Instant>,
    prompt: &str,
) -> Result<AttemptRun> {
    agent.deadline = deadline;
    let outcome = agent.run(prompt);
    // a job the attempt left running is its work: it ends with it, and
    // attempts running beside it keep theirs
    ibexx::jobs::end_in(&agent.ctx.workspace);
    let outcome = outcome?;
    Ok(AttemptRun {
        text: outcome.text,
        stop: outcome.stop,
        tokens: budget.tokens_used(),
        tool_calls: budget.tool_calls_used(),
        session: session_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        climb_allowance_used_up: total.used_up(),
    })
}

/// Say which hidden or protected paths a run changed anyway: the file tools
/// refuse them, but a command the person allowed is not bound by them.
fn warn_guarded(rules: &PathRules, workspace: &Path, diff: &ibexx::snapshot::Diff) {
    let touched = rules.guarded(
        workspace,
        diff.added
            .iter()
            .chain(diff.removed.iter())
            .chain(diff.changed.iter()),
    );
    if !touched.is_empty() {
        eprintln!(
            "ibexx: warning: {} guarded path(s) changed during this run: {}. `ibexx undo` puts them back.",
            touched.len(),
            touched.join(", ")
        );
    }
}

/// The OS sandbox `--sandbox` asks for, with `rules`'s paths, `store` and
/// `--sandbox-hide`'s kept out of reach. None without `--sandbox`.
fn sandbox_of(args: &AgentArgs, rules: &PathRules, store: &Path) -> Result<Option<Sandbox>> {
    if !args.sandbox && !args.sandbox_hide.is_empty() {
        bail!("--sandbox-hide needs --sandbox");
    }
    if !args.sandbox {
        return Ok(None);
    }
    if !Sandbox::available() {
        bail!(
            "--sandbox needs {}: {}, or drop --sandbox",
            Sandbox::backend(),
            Sandbox::how_to_get()
        );
    }
    let mut sandbox = rules.sandbox();
    sandbox.hidden.push(store.to_path_buf());
    for path in &args.sandbox_hide {
        sandbox.masked.push(
            path.canonicalize()
                .with_context(|| format!("--sandbox-hide {} not found", path.display()))?,
        );
    }
    Ok(Some(sandbox))
}

/// `sandbox`, with the paths of `--agent-writable` open to an outside agent.
fn with_writable(sandbox: Option<Sandbox>, args: &AgentArgs) -> Result<Option<Sandbox>> {
    sandbox
        .map(|mut sandbox| {
            for path in &args.agent_writable {
                sandbox.writable.push(
                    path.canonicalize().with_context(|| {
                        format!("--agent-writable {} not found", path.display())
                    })?,
                );
            }
            Ok(sandbox)
        })
        .transpose()
}

/// The flags that shape Ibexx's own agent: its model, its tools, what it may
/// do unasked, how long it may go on. Another agent's command line has its
/// own for all of these.
const OWN_AGENT_ONLY: [&str; 26] = [
    "--model",
    "--provider",
    "--base-url",
    "--api-key-env",
    "--cache",
    "--effort",
    "--consult-model",
    "--web-model",
    "--plan-model",
    "--fallback",
    "--allow",
    "--yes",
    "--max-turns",
    "--shorten-at",
    "--shorten-by",
    "--diagnostics",
    "--no-diagnostics",
    "--delegate",
    "--scripting",
    "--topo",
    "--topo-tools",
    "--no-topo",
    "--lookup",
    "--no-skills",
    "--mcp-header",
    "--script",
];

/// Which of the flags given are for Ibexx's own agent, where another agent's
/// command line does the work. They were taken without a word and did
/// nothing: `--agent "..." --model X --allow read` read as if the outside
/// agent were held to that model and to reading.
fn unused_with_agent(given: impl IntoIterator<Item = String>) -> Vec<&'static str> {
    let given: Vec<String> = given.into_iter().collect();
    OWN_AGENT_ONLY
        .into_iter()
        .filter(|flag| {
            given
                .iter()
                .any(|arg| arg == flag || arg.starts_with(&format!("{flag}=")))
        })
        .collect()
}

/// Say so, once, when flags were given that an outside agent does not go by.
fn say_unused_with_agent() {
    let unused = unused_with_agent(std::env::args().skip(1));
    if unused.is_empty() {
        return;
    }
    let (it, does) = if unused.len() == 1 {
        ("is", "does")
    } else {
        ("are", "do")
    };
    eprintln!(
        "ibexx: {} {it} for Ibexx's own agent and {does} nothing with --agent: the outside agent goes by its own settings",
        unused.join(", ")
    );
}

/// `run --agent`: another agent's command line does the task. Ibexx takes a
/// save point first, so `ibexx undo` works on whatever the agent did, holds it
/// in the sandbox when asked to, and says how many files it left changed.
fn run_outside_agent(
    workspace: &Path,
    args: &AgentArgs,
    command: &str,
    task: &str,
    carry_on: bool,
) -> Result<()> {
    if args.max_tokens.is_some() || args.max_tool_calls.is_some() {
        bail!("token and tool-call limits cannot be enforced on an external agent; use --agent-timeout");
    }
    if !args.mcp.is_empty() {
        bail!("--mcp works with the built-in agent only");
    }
    let rules = PathRules::new(workspace, &args.hide, &args.protect)?;
    if !args.sandbox && rules.has_hidden() {
        bail!("--agent with --hide needs --sandbox, because an external agent is not bound by Ibexx's own tools");
    }
    say_unused_with_agent();
    // the save points are what `undo` restores from. the agent must not reach them.
    let sandbox = with_writable(
        sandbox_of(args, &rules, &home::project_data(workspace))?,
        args,
    )?;

    let store = store_of(workspace)?;
    let session_dir = new_session(workspace)?;
    let log = EventLog::open(session_dir.join("events.jsonl"))?;
    let start = store.snapshot(workspace)?;
    log.append(Event::Snapshot {
        id: start.clone(),
        label: START_POINT.to_string(),
    })?;
    log.append(Event::SessionStart {
        task: task.to_string(),
        snapshot: Some(start.clone()),
        pictures: 0,
    })?;
    fs::write(session_dir.join("prompt.txt"), task)?;

    let mut envs = vec![("IBEXX_PROMPT", task)];
    if carry_on {
        envs.push(("IBEXX_CONTINUE", "1"));
    }
    let limit = Duration::from_secs(args.agent_timeout);
    let out = run_sh_env(workspace, command, limit, sandbox.as_ref(), &envs)?;
    fs::write(session_dir.join("agent.log"), out.combined())?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !said.is_empty() {
        println!("{said}");
    }
    log.append(Event::ModelResponse {
        text: (!said.is_empty()).then(|| said.clone()),
        tool_calls: Vec::new(),
        usage: Usage::default(),
        model: None,
        writing_ms: None,
    })?;

    let now = store.snapshot(workspace)?;
    let diff = Store::diff(&store.manifest(&start)?, &store.manifest(&now)?);
    let changed = diff.added.len() + diff.removed.len() + diff.changed.len();
    let failure = if out.timed_out {
        Some(format!(
            "the agent was stopped after {} seconds",
            limit.as_secs()
        ))
    } else {
        match out.code {
            Some(0) => None,
            Some(code) => Some(format!("the agent exited with code {code}")),
            None => Some("the agent was ended by a signal".to_string()),
        }
    };
    log.append(Event::SessionEnd {
        reason: failure.clone().unwrap_or_else(|| "done".to_string()),
    })?;
    eprintln!(
        "ibexx: {changed} file(s) changed.{} Session: {}",
        if changed > 0 {
            " `ibexx undo` puts them back."
        } else {
            ""
        },
        session_dir.display()
    );
    if !rules.is_empty() {
        // without the sandbox nothing held the agent to --protect. say so if it went through.
        warn_guarded(&rules, workspace, &diff);
    }
    if let Some(failure) = failure {
        // the end of what it wrote to standard error is usually the reason
        let errors = String::from_utf8_lossy(&out.stderr);
        let lines: Vec<&str> = errors.lines().filter(|l| !l.trim().is_empty()).collect();
        for line in &lines[lines.len().saturating_sub(5)..] {
            eprintln!("  {line}");
        }
        bail!("{failure}");
    }
    Ok(())
}

/// The file in a session directory that holds the conversation so far.
fn save_messages(session_dir: &Path, messages: &[Message]) -> Result<()> {
    // nothing said, nothing to carry on: a chat in which only `/help` was
    // typed was offered as a session
    if messages.is_empty() {
        return Ok(());
    }
    save_conversation(session_dir, messages)
}

/// The session to carry on and what was said in it: the one the person
/// picked, or with `--continue` the one worked in most recently. None for a
/// new session.
fn carried(
    workspace: &Path,
    carry_on: bool,
    session: Option<&str>,
    args: &AgentArgs,
) -> Result<Option<Carried>> {
    let home = home::dir();
    let entry = match session {
        Some(which) => sessions::pick(home.as_deref(), workspace, which)?,
        None if carry_on => {
            // the person's own come first. one that came with the folder
            // holds a conversation nobody here had, and is never picked
            // without being named.
            let mut entries = sessions::list(home.as_deref(), workspace);
            match entries.first() {
                Some(first) if first.ours => entries.swap_remove(0),
                Some(_) => bail!(
                    "there is no session of yours to continue in this workspace. {} came with the folder: `ibexx sessions` shows them, and `--session <name>` carries one on",
                    entries.len()
                ),
                None => bail!("there is no conversation to continue in this workspace"),
            }
        }
        None => return Ok(None),
    };
    let held = sessions::hold(&entry.dir)?;
    // named by the person, so theirs from now on
    sessions::claim(home.as_deref(), workspace, &entry.dir)?;
    let mut messages = sessions::conversation(&entry)?;
    let mut notes = ibexx::tools::folder_note(workspace);
    notes.push_str(&ibexx::memory::opening(home::dir().as_deref(), workspace));
    // the code map is made anew, not taken from the folder: a session's
    // folder can come with a project, and its words are not the harness's
    if args.topo {
        let rules = PathRules::new(workspace, &args.hide, &args.protect)?;
        notes.push_str(&ibexx::topo::prompt_map(
            &ToolCtx::new(workspace)
                .with_data(home::project_data(workspace))
                .with_rules(rules),
        ));
    }
    own_brief(&mut messages, &notes);
    // said before the work starts. a number in the list means another
    // session after every use, since the one worked in last heads it.
    eprintln!(
        "ibexx: carrying on session {}: {}",
        entry.name,
        short(&entry.first, 70)
    );
    // a note written as the last turn ended, which nobody read. taken now,
    // it would reach the agent as if the person had just said it.
    if let Some(note) = take_note(&entry.dir.join("inbox"))? {
        eprintln!(
            "ibexx: a note from last time was never read, and is not sent now: {}",
            short(&note, 300)
        );
    }
    Ok(Some((entry.dir, messages, held)))
}

/// A session to go on with: its folder, what was said in it, and the hold
/// that keeps it this program's alone.
type Carried = (PathBuf, Vec<Message>, fs::File);

/// Where a line typed into a chat goes.
#[derive(Clone, Copy)]
enum Ear {
    /// The agent is waiting: the line is the next message.
    Idle,
    /// The agent is working: the line is a note for its next step.
    Working,
    /// The agent asked whether an action is allowed: the line is the answer.
    Asking,
}

/// The chat loop. One thread owns the input for the whole chat, because a
/// line means something different depending on what the agent is doing.
fn chat(
    mut setup: Setup,
    workspace: &Path,
    carried: Option<Carried>,
    ask_approval: bool,
    budget: Budget,
) -> Result<()> {
    // asked before the reader thread starts. on Windows a question about the
    // input waits behind a read already blocked on it, so asking later could
    // hang forever when the input is a pipe.
    let at_terminal = io::stdin().is_terminal();
    let store = Arc::new(store_of(workspace)?);
    let (session_dir, mut messages, _held) = match carried {
        Some(carried) => carried,
        None => {
            // a new session is claimed as it is made
            let dir = new_session(workspace)?;
            let held = sessions::hold(&dir)?;
            (dir, Vec::new(), held)
        }
    };
    let inbox = session_dir.join("inbox");
    let allowed = setup.allowed.clone();
    let own = setup.own.clone();
    let ear = Arc::new(Mutex::new(Ear::Idle));
    let (said_tx, said_rx) = mpsc::channel::<String>();
    let (answer_tx, answer_rx) = mpsc::channel::<String>();
    {
        let (ear, inbox, own) = (ear.clone(), inbox.clone(), own.clone());
        thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                // held until the line is delivered. the main loop takes this lock to
                // say a turn has ended, so a note cannot land after its last look at
                // the inbox and sit there unread while the chat waits for input.
                let now = ear.lock().expect("ear lock poisoned");
                let leaving = matches!(line.trim(), "/exit" | "/quit");
                match *now {
                    Ear::Asking => {
                        let _ = answer_tx.send(line);
                    }
                    Ear::Working if own.message_for(&line).is_some() => {
                        // one of the person's commands: what it stands for is the note
                        let note = own.message_for(&line).unwrap_or_default();
                        if let Err(error) = leave_note(&inbox, &note) {
                            eprintln!("ibexx: could not pass that on: {error}");
                        }
                    }
                    Ear::Working if line.trim_start().starts_with('!') => {
                        // a command of the person's own. as a note, the model
                        // would be handed the line to make sense of.
                        eprintln!(
                            "ibexx: a command of your own runs between turns, so `{}` was not run. Send it when the reply is done.",
                            line.trim()
                        );
                    }
                    Ear::Working if !leaving && !matches!(typed_line(&line), Typed::Words) => {
                        // a word to the harness. passed on as a note, the
                        // model would be handed "/undo" to make sense of.
                        eprintln!(
                            "ibexx: a command works between turns, so `{}` was not passed on. Send it when the reply is done.",
                            line.trim()
                        );
                    }
                    Ear::Working
                        if matches!(
                            line.trim().to_ascii_lowercase().as_str(),
                            "y" | "yes" | "n" | "no" | "a" | "always"
                        ) =>
                    {
                        // an answer with no question open. as a note it
                        // would reach the model as a bare "y".
                        eprintln!(
                            "ibexx: `{}` came when no question was open, so it was not used.",
                            line.trim()
                        );
                    }
                    Ear::Working if !leaving => {
                        if !line.trim().is_empty() {
                            if let Err(error) = leave_note(&inbox, &line) {
                                eprintln!("ibexx: could not pass that on: {error}");
                            }
                        }
                    }
                    _ => {
                        if said_tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
            // The senders drop here, which ends the chat when the input ends.
        });
    }

    if ask_approval {
        let ear = ear.clone();
        let answers = Mutex::new(answer_rx);
        let allowed = allowed.clone();
        setup.policy = setup
            .policy
            .clone()
            .with_approver(Arc::new(move |tool, args, effect| {
                *ear.lock().expect("ear lock poisoned") = Ear::Asking;
                if at_terminal {
                    // the bell: the work waits for an answer
                    eprint!("\u{7}");
                }
                eprint!("{}", ask_line(tool, args, effect, &allowed));
                let _ = io::stderr().flush();
                let answers = answers.lock().expect("answers lock poisoned");
                // only what is typed from here on answers this question. a
                // second `y` sent along with the first sat here and allowed
                // the next command before it was shown.
                while answers.try_recv().is_ok() {}
                let answer = answers.recv().unwrap_or_default();
                drop(answers);
                *ear.lock().expect("ear lock poisoned") = Ear::Working;
                answered(&answer, tool, args, &allowed)
            }));
    }

    let mut agent = session_in(&setup, workspace, Some(&store), budget, &session_dir)?;
    // written down at every step, so a chat whose window is closed mid-turn
    // can be carried on
    agent.keep = Some(keep_in(&session_dir));
    say_rules(&agent);
    // What the person just sent, so the screen can tell it from a note that
    // came in while the agent was working.
    let sent = Arc::new(Mutex::new(String::new()));
    // the save point taken before the first change a message led to. `/undo`
    // goes back through these, one message at a time.
    let first_save = Arc::new(Mutex::new(None::<String>));
    let mut points: Vec<String> = Vec::new();
    // set by `/plan first`: messages are answered with a plan until `/go`
    let mut plan_first = false;
    // a planning turn ended with a plan, which `/go` starts
    let mut planned = false;
    {
        let sent = sent.clone();
        let first_save = first_save.clone();
        // where the work stands, and the lines of it already on the screen
        let plan = Mutex::new((ibexx::status::Tracker::new(), Vec::<String>::new()));
        // what the record says against the work, under the reply that earned it,
        // as `ibexx run` says it at its end
        let watch = Mutex::new(ibexx::flags::Watch::new());
        agent.log.observe(move |event| {
            if let Event::ModelResponse {
                text: Some(text), ..
            } = event
            {
                println!("{}", text.trim());
            }
            {
                let mut watch = watch.lock().expect("watch lock poisoned");
                let before = watch.flags().len();
                if watch.take(event) {
                    for flag in &watch.flags()[before..] {
                        eprintln!("ibexx: check this: {}", flag.text);
                    }
                }
            }
            if let Event::SavePointsOff { files } = event {
                eprintln!(
                    "Save points are off in this folder: it has {files} files, more than {}. A .gitignore can leave some out.",
                    ibexx::snapshot::MAX_SAVED_FILES
                );
            }
            if let Event::Snapshot { id, label } = event {
                if label == SAVE_POINT {
                    first_save
                        .lock()
                        .expect("save lock poisoned")
                        .get_or_insert_with(|| id.clone());
                }
            }
            // the plan is shown as steps, and only what changed in it
            let mut moved = Vec::new();
            {
                let mut plan = plan.lock().expect("plan lock poisoned");
                let at = ibexx::eventlog::now_ms();
                if plan.0.take(event, at) {
                    let lines = plan.0.status().lines();
                    moved = lines
                        .iter()
                        .filter(|line| !plan.1.contains(line))
                        .cloned()
                        .collect();
                    plan.1 = lines;
                }
            }
            // a reply's plan goes above the calls sent with it; what a result
            // does to the plan goes below the result
            let reply = matches!(event, Event::ModelResponse { .. });
            if reply {
                for line in &moved {
                    println!("  {line}");
                }
            }
            match event {
                Event::ModelResponse { tool_calls, .. } => {
                    for call in tool_calls.iter().filter(|call| call.name != "set_plan") {
                        println!("  {} {}", call.name, short(&call.args.to_string(), 80));
                    }
                }
                Event::ToolResult {
                    tool,
                    ok: false,
                    output,
                    ..
                } => println!("  {tool} failed: {}", short(output, 80)),
                Event::UserMessage { text, .. }
                    if *text != *sent.lock().expect("sent lock poisoned") =>
                {
                    println!("  got your note: {}", short(text, 80));
                }
                _ => {}
            }
            if !reply {
                for line in &moved {
                    println!("  {line}");
                }
            }
        });
    }

    if at_terminal {
        println!("Type a message and press enter. A line typed while it works reaches it at its next step. /help lists the commands, /exit ends the chat.");
    }
    loop {
        // A line that came in just as the last turn ended is the next message.
        let next = match take_note(&inbox)? {
            Some(text) => Some(text),
            None => {
                if at_terminal {
                    print!("> ");
                    io::stdout().flush()?;
                }
                said_rx.recv().ok()
            }
        };
        let Some(line) = next else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if matches!(line, "/exit" | "/quit") {
            break;
        }
        if let Some(command) = line.strip_prefix('!').map(str::trim) {
            // the person's own command: run at once, by them and not by the
            // model, so nothing is asked and no reply is paid for. the agent
            // hears of it with their next message.
            if command.is_empty() {
                println!("Put the command after the `!`, as in `!git status`.");
                continue;
            }
            match ibexx::tools::run_sh(
                workspace,
                command,
                Duration::from_secs(ibexx::agent::OWN_COMMAND_SECONDS),
            ) {
                Ok(ran) => {
                    let output = ran.combined();
                    print!("{output}");
                    if !output.is_empty() && !output.ends_with('\n') {
                        println!();
                    }
                    if ran.timed_out {
                        println!(
                            "(stopped after {} seconds)",
                            ibexx::agent::OWN_COMMAND_SECONDS
                        );
                    } else if ran.code != Some(0) {
                        println!(
                            "(exit code {})",
                            ran.code.map_or("none".to_string(), |code| code.to_string())
                        );
                    }
                    agent.log.append(Event::Ran {
                        command: command.to_string(),
                        code: ran.code,
                        output: output.clone(),
                    })?;
                    agent
                        .aside
                        .lock()
                        .expect("aside lock poisoned")
                        .push(ibexx::agent::own_command(command, &ran));
                }
                Err(error) => eprintln!("ibexx: {error:#}"),
            }
            continue;
        }
        // one of the person's own commands, or a skill by name: what it stands for goes
        let expanded = own.message_for(line);
        let typed = if expanded.is_some() {
            Typed::Words
        } else {
            typed_line(line)
        };
        // what goes to the agent: the line, or the go-ahead that `/go` stands for
        let mut said = expanded.as_deref().unwrap_or(line);
        // only a plan that was laid out can be gone ahead with
        let go = matches!(typed, Typed::Command("go", _)) && plan_first && planned;
        if go {
            plan_first = false;
            planned = false;
            said = "Go ahead with the plan.";
        }
        if !go && !matches!(typed, Typed::Words) {
            // a word to the harness, never to the model
            match typed {
                Typed::Command("go", _) => println!(
                    "Nothing is waiting for a go-ahead. `/plan first` makes your next message a planning turn."
                ),
                Typed::Command("plan", true) => {
                    plan_first = !plan_first;
                    planned = false;
                    println!(
                        "{}",
                        if plan_first {
                            "Plan first is on. Your next message is answered with a plan, and nothing is changed or run. /go starts the work."
                        } else {
                            "Plan first is off."
                        }
                    );
                }
                Typed::Command(name, all) => {
                    if let Err(error) = chat_command(
                        name,
                        all,
                        &store,
                        &agent,
                        &allowed,
                        &mut messages,
                        &mut points,
                    ) {
                        eprintln!("ibexx: {error:#}");
                    }
                    if name == "help" {
                        println!("{}", own.help());
                    }
                }
                Typed::NotQuite(name) => println!(
                    "`/{name}` is a command and stands alone{}. Nothing was done. To say this to the agent, begin the line with another word.",
                    if name == "undo" { ", or with `all`" } else { "" }
                ),
                Typed::NoSuch(name) => println!("There is no command /{name}. /help lists them."),
                Typed::Words => {}
            }
            save_messages(&session_dir, &messages)?;
            io::stdout().flush()?;
            continue;
        }
        *sent.lock().expect("sent lock poisoned") = said.to_string();
        *ear.lock().expect("ear lock poisoned") = Ear::Working;
        *first_save.lock().expect("save lock poisoned") = None;
        // read anew for every message, as the app does: a chat is open for
        // hours, and a rule written down meanwhile was never seen by it
        agent.standing = Some(standing::load(workspace, home::dir().as_deref()));
        let result = if plan_first {
            agent.plan_with(&mut messages, said, Vec::new())
        } else if messages.is_empty() {
            agent.start(&mut messages, said)
        } else {
            agent.follow_up(&mut messages, said)
        };
        *ear.lock().expect("ear lock poisoned") = Ear::Idle;
        // also when the turn ended in an error: what it changed is still changed
        points.extend(first_save.lock().expect("save lock poisoned").take());
        // a planning turn that came to its end laid out a plan to go ahead with
        planned = plan_first && matches!(&result, Ok(outcome) if outcome.stop == Stop::Done);
        match result {
            Ok(outcome) => match &outcome.stop {
                Stop::Done => {}
                Stop::MaxTurns => println!("(stopped at the turn limit)"),
                Stop::Budget(reason) => println!("(stopped: {reason})"),
                Stop::Stopped => println!("(stopped)"),
            },
            Err(error) => eprintln!("ibexx: {error:#}"),
        }
        save_messages(&session_dir, &messages)?;
        if at_terminal {
            // the bell: the reply is done, for a person who looked away
            print!("\u{7}");
        }
        io::stdout().flush()?;
    }
    eprintln!(
        "ibexx: session {}. `ibexx chat --continue` picks it up again.",
        session_dir.display()
    );
    Ok(())
}

/// The notes kept from earlier sessions in this project, as a numbered list.
fn say_memory(workspace: &Path) {
    let Some(home) = home::dir() else {
        println!("No home folder was found, so no notes are kept.");
        return;
    };
    let notes = ibexx::memory::notes(&home, workspace);
    if notes.is_empty() {
        println!("No notes are kept for this project. The agent can save one with your yes, and the next session starts with it.");
    } else {
        println!("Notes every session in this project starts with:");
        for (n, note) in notes.iter().enumerate() {
            println!("{:>3}  {note}", n + 1);
        }
        println!("Take one away with `ibexx memory --forget <number>`.");
    }
    println!(
        "Kept in {}",
        ibexx::memory::file(&home, workspace).display()
    );
}

/// The skills found for this project, each with where it was found, and
/// the places that were looked in.
fn say_skills(workspace: &Path) -> Result<()> {
    let (home, person) = (home::dir(), home::person());
    let set = settings::load(home.as_deref())?;
    let only = set
        .skills_from
        .as_deref()
        .map(skills::sources)
        .transpose()?;
    let extra: Vec<PathBuf> = set.skills_dirs.iter().map(PathBuf::from).collect();
    let found = skills::find_with(
        workspace,
        home.as_deref(),
        person.as_deref(),
        only.as_deref(),
        &extra,
    );
    if found.is_empty() {
        println!("No skills were found. A skill is a folder with a SKILL.md in it.");
    } else {
        let width = found
            .iter()
            .map(|s| s.name.chars().count())
            .max()
            .unwrap_or(0);
        println!("Skills the agent can load here:");
        for skill in &found {
            let line: String = skill.description.chars().take(100).collect();
            let manual = if skill.manual {
                " (only when you name it)"
            } else {
                ""
            };
            println!("  {:<width$}  {}{manual}", skill.name, skill.from);
            if !line.is_empty() {
                println!("  {:<width$}  {line}", "");
            }
        }
    }
    println!("Looked in:");
    let mut said: Vec<String> = Vec::new();
    for place in skills::places_with(workspace, home.as_deref(), person.as_deref(), &extra) {
        // a plugin is two places under one name: its skills folder and itself
        if said.contains(&place.said) {
            continue;
        }
        let off = only
            .as_ref()
            .is_some_and(|only| !only.contains(&place.source));
        let note = if off {
            " (switched off in your settings)"
        } else if place.folder.is_dir() {
            ""
        } else {
            " (not there)"
        };
        println!("  {}{note}", place.said);
        said.push(place.said);
    }
    if person.is_none() {
        println!(
            "IBEXX_HOME is set, so the folders of other tools in your home folder are left out."
        );
    }
    Ok(())
}

/// What the person allowed for good in this project, as a numbered list.
fn say_allowed(allowed: &Allowed) {
    let rules = allowed.rules();
    if rules.is_empty() {
        println!("Nothing is allowed for good in this project. Answer `a` when asked about a call to remember it.");
    } else {
        println!("Allowed for good in this project, without asking:");
        for (n, rule) in rules.iter().enumerate() {
            println!("{:>3}  {}", n + 1, rule.label());
        }
        println!("Take one back with `ibexx allowed --forget <number>`.");
    }
    if let Some(file) = allowed.file() {
        println!("Kept in {}", file.display());
    }
}

/// The sessions of this project that can be carried on.
fn say_sessions(workspace: &Path) {
    let entries = sessions::list(home::dir().as_deref(), workspace);
    if entries.is_empty() {
        println!("There is no session to carry on in this workspace yet.");
        return;
    }
    let now = ibexx::eventlog::now_ms();
    let (ours, came): (Vec<_>, Vec<_>) = entries.iter().partition(|entry| entry.ours);
    for (n, entry) in ours.iter().enumerate() {
        println!(
            "{:>3}  {:<11} {}",
            n + 1,
            sessions::ago(now, entry.last_ms),
            short(&entry.first, 70)
        );
        if let Some(last) = &entry.last {
            println!("{:16} last: {}", "", short(last, 64));
        }
    }
    if !ours.is_empty() {
        println!("Carry one on with `ibexx chat --session <number>` or `ibexx run --session <number> \"...\"`.");
    }
    if !came.is_empty() {
        // no number: a conversation nobody here had is not picked by a slip of the hand
        println!("Came with the folder, not started on this computer:");
        for entry in &came {
            println!(
                "     {:<11} {}",
                sessions::ago(now, entry.last_ms),
                short(&entry.first, 70)
            );
            println!("{:16} name: {}", "", entry.name);
        }
        println!("What these hold was not said here, and the agent would take it for your own conversation. To carry one on anyway, give its name: `--session <name>`.");
    }
}

const CHAT_HELP: &str = "Commands, between turns:
  /undo        put the files back as they were before your last message that changed them
  /undo all    put the files back as they were before this chat changed any
  !command     run a command yourself, at once: no model, no question. The agent
               is told what it printed with your next message.
  /plan        where the work stands
  /plan first  make your next messages planning turns: the agent reads and lays out
               a plan, and changes and runs nothing. Again switches it off.
  /go          start the work that was planned
  /usage       tokens and tool calls so far
  /rules       the rules files this session reads
  /allowed     what you allowed for good in this project
  /memory      the notes kept from earlier sessions in this project
  /sessions    the sessions of this project that can be carried on
  /exit        end the chat";

/// The commands a chat takes.
const COMMANDS: [&str; 12] = [
    "help", "undo", "plan", "go", "usage", "cost", "rules", "allowed", "memory", "sessions",
    "exit", "quit",
];

/// What a line typed into a chat is.
enum Typed<'a> {
    /// A command and nothing else: its name, and whether its one extra word
    /// followed it: `all` after `/undo`, `first` after `/plan`.
    Command(&'a str, bool),
    /// Begins like a command and goes on. Nothing is done with it. Read as
    /// the command, "/undo all the formatting changes" took back everything.
    NotQuite(&'a str),
    /// One word after a slash that is no command: a slip of the hand.
    NoSuch(&'a str),
    /// Words for the agent. A line may begin with a slash and be that:
    /// "/usr/bin/x is broken, why?"
    Words,
}

fn typed_line(line: &str) -> Typed<'_> {
    let Some(rest) = line.trim().strip_prefix('/') else {
        return Typed::Words;
    };
    let mut words = rest.split_whitespace();
    let name = words.next().unwrap_or("");
    let more: Vec<&str> = words.collect();
    if !COMMANDS.contains(&name) {
        let slip =
            more.is_empty() && !name.is_empty() && name.chars().all(|c| c.is_ascii_alphabetic());
        return if slip {
            Typed::NoSuch(name)
        } else {
            Typed::Words
        };
    }
    match more.as_slice() {
        [] => Typed::Command(name, false),
        ["all"] if name == "undo" => Typed::Command(name, true),
        ["first"] if name == "plan" => Typed::Command(name, true),
        _ => Typed::NotQuite(name),
    }
}

/// A command typed into a chat: a word to the harness. It never reaches the
/// model as a message. When it changes the files, the conversation is told,
/// so the agent does not go on as if they were there.
fn chat_command(
    name: &str,
    all: bool,
    store: &Store,
    agent: &Agent,
    allowed: &Allowed,
    messages: &mut Vec<Message>,
    points: &mut Vec<String>,
) -> Result<()> {
    let workspace = agent.ctx.workspace.as_path();
    match name {
        "help" => println!("{CHAT_HELP}"),
        "undo" => {
            if points.is_empty() {
                // only what this chat did. a session carried on from days ago
                // has save points from then, and going back to one would take
                // everything made since with it.
                println!("This chat has changed no file yet, so there is nothing to undo. Outside the chat, `ibexx undo` takes back what an earlier session did.");
                return Ok(());
            }
            // one message back at a time, past any whose changes are already gone
            let mut done = None;
            while let Some(id) = if all { points.first() } else { points.last() }.cloned() {
                let undone = match store.restore_keeping(&id, workspace) {
                    Ok(undone) => undone,
                    Err(error) => {
                        if !messages.is_empty() {
                            messages.push(Message::user(
                                "[From the harness, not typed by the person: the person started to undo your changes and it stopped on an error, so some files may be back as they were before and some not. Read a file again before you rely on it.]",
                            ));
                        }
                        return Err(error);
                    }
                };
                if all {
                    points.clear();
                } else {
                    points.pop();
                }
                if !undone.diff.is_empty() {
                    done = Some((id, undone));
                    break;
                }
            }
            let Some((id, undone)) = done else {
                println!("The files already are as they were, so there is nothing to undo.");
                return Ok(());
            };
            report_restore(&id, &undone);
            if !messages.is_empty() {
                messages.push(Message::user(undone.diff.notice()));
            }
        }
        "plan" => {
            let records = EventLog::read(agent.log.path()).unwrap_or_default();
            let lines = ibexx::status::Tracker::of(&records).lines();
            if lines.is_empty() {
                println!("The agent set no plan in this session.");
            }
            for line in lines {
                println!("{line}");
            }
        }
        "usage" | "cost" => println!(
            "{} tokens and {} tool calls in this chat so far.",
            agent.budget.tokens_used(),
            agent.budget.tool_calls_used()
        ),
        "rules" => match agent.standing.as_ref().filter(|s| !s.from.is_empty()) {
            Some(standing) => println!("Rules from {}.", standing.from.join(" and ")),
            None => println!("No rules file. Ibexx reads IBEXX.md, AGENTS.md or CLAUDE.md in the folder, and rules.md in your Ibexx folder."),
        },
        "allowed" => say_allowed(allowed),
        "memory" => say_memory(workspace),
        "sessions" => say_sessions(workspace),
        other => println!("There is no command /{other}. /help lists them."),
    }
    Ok(())
}

/// A yes to the question a chat starts with: the latest release in this
/// program's place, then the chat started again on it, with the same words.
/// One that cannot be put in is said, and the chat goes on as it is.
fn update_and_go_on() -> Result<()> {
    let program = std::env::current_exe().context("finding this program")?;
    match ibexx::update::update(&program) {
        Ok(ibexx::update::Updated::To { from, to }) => {
            eprintln!("ibexx: Ibexx {to} is installed, in place of {from}.");
            let status = std::process::Command::new(&program)
                .args(std::env::args_os().skip(1))
                .status()
                .context("starting the new version")?;
            std::process::exit(status.code().unwrap_or(1));
        }
        Ok(ibexx::update::Updated::Latest(version)) => {
            eprintln!("ibexx: Ibexx {version} is the latest.");
        }
        Err(problem) => {
            eprintln!(
                "ibexx: the update did not go through ({problem:#}). Going on with this version."
            );
        }
    }
    Ok(())
}

fn real_main() -> Result<()> {
    let mut cli = Cli::parse();
    if let Ok(program) = std::env::current_exe() {
        // what an earlier update set aside, now that it no longer runs
        ibexx::update::tidy(&program);
    }
    if !matches!(cli.command, Cmd::Update) {
        // a chat asks, as the person is there; a run or a climb only says
        let chat = matches!(cli.command, Cmd::Chat { .. });
        if ibexx::update::check(home::dir().as_deref(), chat) == ibexx::update::Said::UpdateNow {
            update_and_go_on()?;
        }
    }
    // what the person set once, for whatever no flag says this time
    let climb = matches!(cli.command, Cmd::Climb { .. });
    if let Cmd::Chat { agent, .. } | Cmd::Run { agent, .. } | Cmd::Climb { agent, .. } =
        &mut cli.command
    {
        agent.settle(&settings::load(home::dir().as_deref())?, climb);
    }
    let workspace = cli
        .workspace
        .canonicalize()
        .with_context(|| format!("workspace {} not found", cli.workspace.display()))?;

    match cli.command {
        Cmd::Chat {
            carry_on,
            session,
            agent: args,
        } => {
            if args.agent_cmd.is_some() {
                bail!("--agent works with run and climb only");
            }
            no_sandbox_here(&args)?;
            let carried = carried(&workspace, carry_on, session.as_deref(), &args)?;
            let setup = setup(&args, &workspace, &[Effect::Read], Cache::OneHour)?;
            let budget = Budget::new(args.max_tokens, args.max_tool_calls);
            chat(setup, &workspace, carried, !args.yes, budget)?;
        }
        Cmd::Run {
            task,
            carry_on,
            session,
            plan_first,
            until,
            review,
            rounds,
            escalate,
            until_timeout,
            agent: args,
        } => {
            if plan_first && args.agent_cmd.is_some() {
                bail!("--plan-first works with Ibexx's own agent, which it can hold to reading. An outside agent is not bound by it");
            }
            // a check that is no command passes at once, and "goal met" follows
            if until.iter().any(|check| check.trim().is_empty()) {
                bail!("--until takes a command, and one given is empty");
            }
            if rounds == Some(0) {
                bail!("--rounds takes 1 or more");
            }
            if until_timeout == Some(0) {
                bail!("--until-timeout takes 1 or more seconds: at 0 every check fails");
            }
            // `auto`: the checks this kind of project comes with, in its place.
            // said twice it is still one set of checks
            let mut until = until;
            let mut seen_auto = false;
            until
                .retain(|check| check.trim() != "auto" || !std::mem::replace(&mut seen_auto, true));
            if let Some(at) = until.iter().position(|check| check.trim() == "auto") {
                let found = ibexx::goal::detect_checks(&workspace);
                if found.is_empty() {
                    bail!("--until auto found nothing in this folder that says how it is checked: name the command, as in --until \"cargo test\"");
                }
                eprintln!(
                    "ibexx: checks for this project: {}",
                    found
                        .iter()
                        .map(|check| format!("`{check}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                until.splice(at..=at, found);
            }
            let looping = !until.is_empty() || review;
            if looping && plan_first {
                bail!("--until and --review keep the agent working, and --plan-first changes nothing: use one or the other");
            }
            if looping && args.agent_cmd.is_some() {
                bail!("--until and --review work with Ibexx's own agent");
            }
            if escalate.is_some() && !looping {
                bail!("--escalate goes with --until or --review");
            }
            if rounds.is_some() && !looping {
                bail!("--rounds goes with --until or --review");
            }
            if until_timeout.is_some() && until.is_empty() {
                bail!("--until-timeout goes with --until");
            }
            if let Some(command) = &args.agent_cmd {
                if session.is_some() {
                    bail!("--session picks one of Ibexx's own conversations, and an outside agent keeps its own. Use --continue with --agent");
                }
                return run_outside_agent(&workspace, &args, command, &task, carry_on);
            }
            let carried = carried(&workspace, carry_on, session.as_deref(), &args)?;
            let carry_on = carried.is_some();
            no_sandbox_here(&args)?;
            let setup = setup(&args, &workspace, &[Effect::Read], Cache::FiveMinutes)?;
            let store = Arc::new(store_of(&workspace)?);
            let budget = Budget::new(args.max_tokens, args.max_tool_calls);
            let (mut agent, session_dir, mut messages, _held) = match carried {
                Some((dir, messages, held)) => {
                    let agent = session_in(&setup, &workspace, Some(&store), budget.clone(), &dir)?;
                    (agent, dir, messages, held)
                }
                None => {
                    let (agent, dir) =
                        start_session(&setup, &workspace, Some(&store), budget.clone())?;
                    let held = sessions::hold(&dir)?;
                    (agent, dir, Vec::new(), held)
                }
            };
            // written down at every step, not only at the end: a run that is
            // killed mid-turn left nothing, and `--continue` then carried on
            // an older conversation without a word
            agent.keep = Some(keep_in(&session_dir));
            say_rules(&agent);
            let from_cache = Arc::new(AtomicU64::new(0));
            agent.log.observe({
                let from_cache = from_cache.clone();
                move |event| {
                    if let Event::ModelResponse { usage, .. } = event {
                        from_cache.fetch_add(usage.cache_read_tokens, Ordering::Relaxed);
                    }
                }
            });
            let mut goal_end: Option<(bool, usize, String)> = None;
            let outcome = if plan_first {
                agent.plan_with(&mut messages, &task, Vec::new())
            } else if looping {
                let named = args
                    .model
                    .clone()
                    .unwrap_or_else(|| "the model".to_string());
                // where the flags say nothing, what the settings file says
                let kept = settings::load(home::dir().as_deref())?;
                let escalate = escalate.clone().or(kept.escalate);
                let rounds = rounds.or(kept.rounds.filter(|most| *most > 0));
                let escalate = match &escalate {
                    Some(name) => Some((
                        name.clone(),
                        same_endpoint(&args, Cache::FiveMinutes, name, args.effort.clone())
                            .ok_or_else(|| anyhow!("--escalate {name}: the stronger model is asked on the same provider as --model, and none is set up"))?,
                    )),
                    None => None,
                };
                say_rounds(&agent);
                let goal = ibexx::goal::GoalLoop {
                    checks: until,
                    timeout: Duration::from_secs(until_timeout.unwrap_or(600)),
                    sandbox: setup.sandbox.clone(),
                    review: review.then(|| (named, setup.model.clone())),
                    rounds: rounds.unwrap_or(5),
                    escalate,
                };
                goal.run(&mut agent, &mut messages, &task, carry_on, Some(&store))
                    .map(|reached| {
                        goal_end = Some((reached.met, reached.rounds, reached.why));
                        ibexx::agent::Outcome {
                            start_point: reached.start_point,
                            save_points: reached.save_points,
                            ..reached.outcome
                        }
                    })
            } else if carry_on {
                agent.follow_up(&mut messages, &task)
            } else {
                agent.start(&mut messages, &task)
            };
            // what was said stays, even when the turn ended in an error, so
            // that `--continue` can pick the conversation up where it broke
            if !messages.is_empty() {
                save_messages(&session_dir, &messages)?;
            }
            let outcome = outcome?;
            if let Some(text) = &outcome.text {
                println!("{text}");
            }
            if plan_first {
                eprintln!(
                    "ibexx: planned only, nothing was changed or run. `ibexx run --continue \"go ahead\"` starts the work, or say there what to change in the plan."
                );
            }
            let why = match &outcome.stop {
                Stop::Done => "done".to_string(),
                Stop::MaxTurns => "stopped at the turn limit".to_string(),
                Stop::Budget(reason) => format!("stopped: {reason}"),
                Stop::Stopped => "stopped".to_string(),
            };
            eprintln!(
                "ibexx: {why} after {} turn(s), {} tokens{}, {} tool call(s). Session: {}",
                outcome.turns,
                budget.tokens_used(),
                match from_cache.load(Ordering::Relaxed) {
                    0 => String::new(),
                    read => format!(" ({read} from cache)"),
                },
                budget.tool_calls_used(),
                session_dir.display()
            );
            if !outcome.save_points.is_empty() {
                eprintln!(
                    "ibexx: {} save point(s) taken. `ibexx undo` puts back what this run changed; `ibexx undo --last` only its last changing step.",
                    outcome.save_points.len()
                );
            }
            // what the run's own record says against its work: a test
            // weakened, or "the tests pass" with no test run to bear it out
            if let Ok(records) = EventLog::read(&session_dir.join("events.jsonl")) {
                for flag in ibexx::flags::Watch::of(&records) {
                    eprintln!("ibexx: check this: {}", flag.text);
                }
            }
            if let (false, Some(start)) = (setup.rules.is_empty(), &outcome.start_point) {
                // The file tools refuse guarded paths, but an approved shell
                // command is not bound by them. Say so if one got through.
                let now = store.snapshot(&workspace)?;
                let diff = Store::diff(&store.manifest(start)?, &store.manifest(&now)?);
                warn_guarded(&setup.rules, &workspace, &diff);
            }
            match goal_end {
                Some((true, rounds, _)) => {
                    eprintln!("ibexx: goal met in {rounds} round(s).");
                }
                Some((false, _, why)) => {
                    eprintln!("ibexx: goal not met: {why}.");
                    leave(2);
                }
                None => {}
            }
            if outcome.stop != Stop::Done {
                // Stopped before the model said it was finished.
                leave(2);
            }
        }
        Cmd::Climb {
            task,
            score,
            judge,
            holdout,
            goal,
            attempts,
            min_delta,
            repeat,
            noise_runs,
            patience,
            target,
            score_timeout,
            climb_max_tokens,
            climb_max_tool_calls,
            climb_max_seconds,
            resume,
            fresh,
            holdout_gate,
            no_attempts,
            parallel,
            agent: args,
        } => {
            if holdout_gate && holdout.is_none() {
                bail!("--holdout-gate needs --holdout");
            }
            if judge && args.agent_cmd.is_some() {
                bail!("--judge works with Ibexx's own agent: the reviewer runs on its model, and another agent's command (--agent) brings none");
            }
            if judge && args.sandbox {
                bail!("--sandbox would do nothing here: it holds the scoring command, and a climb with --judge has none. To keep paths away from the agent and the reviewer use --hide and --protect");
            }
            if parallel == 0 {
                bail!("--parallel needs at least 1");
            }
            if parallel > 1 && args.agent_cmd.is_some() {
                bail!("--parallel works with the built-in agent only, not with --agent");
            }
            if parallel > 1 && args.sandbox {
                bail!("--parallel cannot be used with --sandbox yet");
            }
            if parallel > 1 && !args.mcp.is_empty() {
                // one server for all attempts, started in the real folder:
                // what its tools change lands there, not in an attempt's copy
                bail!("--parallel cannot be used with an outside tool server (--mcp, or `mcp` in the settings file): its tools would work in the real folder, not in each attempt's copy. Give `--mcp none` to leave the servers out");
            }
            let deadline = climb_max_seconds.map(|s| Instant::now() + Duration::from_secs(s));
            let goal: Goal = goal.parse().map_err(|e: String| anyhow!(e))?;
            if min_delta < 0.0 {
                bail!("--min-delta cannot be negative");
            }
            let mut setup = setup(
                &args,
                &workspace,
                &[Effect::Read, Effect::Write],
                Cache::FiveMinutes,
            )?;
            if args.agent_cmd.is_some() {
                say_unused_with_agent();
                // An external agent has its own tools, so only the sandbox
                // binds it. Without one it could read the hidden paths and the
                // climb record, which holds the held-out numbers.
                if !args.sandbox && (setup.rules.has_hidden() || holdout.is_some()) {
                    bail!("--agent with --hide or --holdout needs --sandbox, because an external agent is not bound by Ibexx's own tools");
                }
                if args.max_tokens.is_some()
                    || args.max_tool_calls.is_some()
                    || climb_max_tokens.is_some()
                    || climb_max_tool_calls.is_some()
                {
                    bail!("token and tool-call limits cannot be enforced on an external agent; use --agent-timeout and --attempts");
                }
            }
            let store_dir = home::project_data(&workspace);
            // the climb record holds the held-out numbers.
            let asked = sandbox_of(&args, &setup.rules, &store_dir)?;
            // what the held-out command reads and every other command is kept from
            let mut held_out_reads = setup.rules.sandbox().hidden;
            held_out_reads.extend(asked.iter().flat_map(|s| s.masked.iter().cloned()));
            // The score command runs agent-influenced code, so it must not see
            // the held-out set. The held-out command is the trusted evaluator;
            // its whole job is to read that set, so only the grader is protected.
            // Without --sandbox it runs as the person, as it always did.
            let holdout_sandbox = asked.as_ref().map(|s| Sandbox {
                hidden: vec![store_dir.clone()],
                protected: s.protected.clone(),
                open: held_out_reads,
                ..Sandbox::default()
            });
            let sandbox = match asked {
                Some(sandbox) => Some(sandbox),
                // a path is hidden and --sandbox was not said. the scoring
                // command runs the code an attempt wrote, and an attempt can
                // ask for the score: left outside the sandbox the shell is
                // in, that code read the hidden path as the person. where
                // this machine has no sandbox the path cannot be kept hidden
                None if setup.rules.has_hidden() && !judge => {
                    Some(setup.sandbox.clone().with_context(|| {
                        format!(
                            "a climb with --hide needs {}, because the scoring command runs what an attempt wrote and could read the hidden paths: {}",
                            Sandbox::backend(),
                            Sandbox::how_to_get()
                        )
                    })?)
                }
                // with --judge nothing an attempt wrote is run to score it
                None if setup.rules.has_hidden() => setup.sandbox.clone(),
                None => None,
            };

            let agent_sandbox = with_writable(sandbox.clone(), &args)?;
            // A climb tracks ignored files too, so an attempt cannot leave a
            // poisoned grader or other state in a path a restore would skip.
            let store = Arc::new(store_of(&workspace)?.tracking_ignored(true));
            let (climb_dir, earlier) = if resume {
                let dir = latest_dir(&climbs_dir(&workspace), "climbs")?;
                let earlier = climb::read_unfinished(&dir.join("climb.jsonl"))?;
                // Resuming puts the best version back. Whatever is in the
                // workspace now is saved first, so nothing is lost by that.
                let found = store.snapshot(&workspace)?;
                let done = earlier
                    .iter()
                    .filter(|e| matches!(e, climb::ClimbEvent::Attempt(_)))
                    .count();
                println!(
                    "Resuming the latest climb: {done} attempt(s) on record. The workspace as it was found is saved as {}.",
                    short_id(&found)
                );
                (dir, earlier)
            } else {
                (stamped_dir(&climbs_dir(&workspace))?, Vec::new())
            };
            let record = climb_dir.join("climb.jsonl");
            let scorer = |command: String, sandbox: Option<Sandbox>| Scorer {
                command,
                timeout: Duration::from_secs(score_timeout),
                repeat: repeat.max(1),
                sandbox,
                noise_runs: 1,
            };
            // only the score that decides is measured for its noise. with
            // --judge there is no command, and this one is never run
            let visible = Scorer {
                noise_runs: noise_runs.max(1),
                ..scorer(score.unwrap_or_default(), sandbox.clone())
            };
            // the agent can run the scoring command itself. an attempt that
            // cannot check its own change works blind. an outside agent
            // brings its own tools.
            // each attempt is written out whole in a folder of its own beside
            // the record, for later attempts and for the person. the record
            // holds the held-out numbers; that folder never does
            let attempts_dir = climb_dir.join("attempts");
            let reads_attempts = args.agent_cmd.is_none() && !no_attempts;
            if args.agent_cmd.is_none() && !judge {
                setup.tools.register(Arc::new(climb::ScoreTool {
                    scorer: visible.clone(),
                    goal,
                }));
            }
            if reads_attempts {
                setup.tools.register(Arc::new(climb::AttemptsTool {
                    dir: attempts_dir.clone(),
                }));
            }
            let total = Budget::new(climb_max_tokens, climb_max_tool_calls);
            // ibexx's own agent, one attempt at a time, carries its conversation on
            let carries = !fresh && parallel <= 1 && args.agent_cmd.is_none();
            // an agent that goes on trying and has nothing kept twice in a row
            // has said, in its way, that nothing is left. 0 lifts the limit.
            let patience = match patience {
                Some(0) => None,
                None if carries => Some(2),
                set => set,
            };
            // the reviewer of a climb with no scoring command: it reads the
            // folder as the agent does, under the same rules, and its
            // records go beside the folder's sessions
            let reviewer = judge.then(|| ibexx::judge::Reviewer {
                model: setup.model.clone(),
                ctx: ToolCtx::new(&workspace)
                    .with_data(store_dir.clone())
                    .with_rules(setup.rules.clone()),
                with_map: setup.tools.get("topo").is_some(),
                budget: total.clone(),
                deadline,
                stop: Some(ibexx::interrupt::flag()),
            });
            let climb = Climb {
                workspace: &workspace,
                store: &store,
                rules: &setup.rules,
                task,
                score: visible,
                holdout: holdout.map(|h| scorer(h, holdout_sandbox)),
                goal,
                attempts,
                min_delta,
                patience,
                target,
                deadline,
                log: Some(record.clone()),
                resume: earlier,
                holdout_gate,
                // Ctrl-C stops a climb on the command line, through the interrupt flag
                stop: None,
                attempts_dir: Some(attempts_dir),
                agent_reads_attempts: reads_attempts,
                judge: reviewer
                    .as_ref()
                    .map(|reviewer| reviewer as &dyn ibexx::judge::Judge),
            };
            // from here Ctrl-C, or `kill` from another program, stops the
            // climb and puts the best version back instead of ending it mid-attempt
            ibexx::interrupt::install();

            type Runner<'a> = Box<dyn FnMut(usize, &str) -> Result<AttemptRun> + 'a>;
            let mut conversation: Option<(Agent, PathBuf, Vec<ibexx::model::Message>)> = None;
            let mut runner: Runner<'_> = match &args.agent_cmd {
                // Another agent does the attempt. Ibexx gives it the prompt,
                // waits, and then judges whatever it left in the workspace.
                Some(command) => Box::new(|attempt: usize, prompt: &str| {
                    let session_dir = new_session(&workspace)?;
                    fs::write(session_dir.join("prompt.txt"), prompt)?;
                    let number = attempt.to_string();
                    // never run past the end of the climb's own time limit.
                    let mut limit = Duration::from_secs(args.agent_timeout);
                    if let Some(deadline) = deadline {
                        let left = deadline.saturating_duration_since(Instant::now());
                        limit = limit.min(left.max(Duration::from_secs(1)));
                    }
                    let out = run_sh_env(
                        &workspace,
                        command,
                        limit,
                        agent_sandbox.as_ref(),
                        &[("IBEXX_PROMPT", prompt), ("IBEXX_ATTEMPT", &number)],
                    )?;
                    fs::write(session_dir.join("agent.log"), out.combined())?;
                    // the agent's closing words are the end of what it printed.
                    let said = String::from_utf8_lossy(&out.stdout);
                    let lines: Vec<&str> = said.lines().filter(|l| !l.trim().is_empty()).collect();
                    let closing = lines[lines.len().saturating_sub(4)..].join(" ");
                    Ok(AttemptRun {
                        text: (!closing.is_empty()).then_some(closing),
                        stop: if out.timed_out {
                            Stop::Budget(format!(
                                "the agent was stopped after {} seconds",
                                limit.as_secs()
                            ))
                        } else {
                            Stop::Done
                        },
                        tokens: 0,
                        tool_calls: 0,
                        session: session_dir
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned()),
                        climb_allowance_used_up: false,
                    })
                }),
                None => Box::new(|_attempt: usize, prompt: &str| {
                    let budget = total.child(args.max_tokens, args.max_tool_calls);
                    if !carries {
                        let (agent, session_dir) =
                            start_session(&setup, &workspace, None, budget.clone())?;
                        return run_attempt(agent, &session_dir, &budget, &total, deadline, prompt);
                    }
                    // one conversation for the whole climb: the first attempt
                    // starts it, and each later one is a message in it
                    let first = conversation.is_none();
                    if first {
                        let (agent, session_dir) =
                            start_session(&setup, &workspace, None, budget.clone())?;
                        conversation = Some((agent, session_dir, Vec::new()));
                    }
                    let (agent, session_dir, messages) =
                        conversation.as_mut().expect("started above");
                    // each attempt has its own allowance, as when it started from nothing
                    agent.budget = budget.clone();
                    agent.deadline = deadline;
                    let outcome = if first {
                        agent.start(messages, prompt)
                    } else {
                        agent.follow_up(messages, prompt)
                    };
                    ibexx::jobs::end_in(&agent.ctx.workspace);
                    let outcome = outcome?;
                    Ok(AttemptRun {
                        text: outcome.text,
                        stop: outcome.stop,
                        tokens: budget.tokens_used(),
                        tool_calls: budget.tool_calls_used(),
                        session: session_dir
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned()),
                        climb_allowance_used_up: total.used_up(),
                    })
                }),
            };
            let mut show = |event: &climb::ClimbEvent| println!("{}", climb::describe(event));
            let report = if parallel > 1 {
                // each attempt of a round works in a copy of the folder. the
                // same rules apply there, and its log goes beside the others.
                // each attempt works in a copy of the folder. a guarded path
                // given in full names the folder itself, which the copy is
                // not: every attempt failed with "outside the workspace".
                // so such a path is taken from the top of the folder.
                let from_the_top = |paths: &[String]| -> Vec<String> {
                    paths
                        .iter()
                        .map(|given| {
                            let path = Path::new(given);
                            path.is_absolute()
                                .then(|| path.canonicalize().ok())
                                .flatten()
                                .and_then(|real| {
                                    real.strip_prefix(&workspace)
                                        .ok()
                                        .map(|below| below.to_string_lossy().replace('\\', "/"))
                                })
                                .unwrap_or_else(|| given.clone())
                        })
                        .collect()
                };
                let (hidden, protected) = (from_the_top(&args.hide), from_the_top(&args.protect));
                let in_copy = |_attempt: usize, prompt: &str, dir: &Path| -> Result<AttemptRun> {
                    let budget = total.child(args.max_tokens, args.max_tool_calls);
                    let rules = PathRules::new(dir, &hidden, &protected)?;
                    // the copy's own guarded paths, and out of sight what the
                    // main folder hides. the copy sits in the store, so the
                    // store is masked, which leaves the copy itself in view.
                    let sandbox = setup.sandbox.as_ref().map(|main| {
                        let mut copy = rules.sandbox();
                        copy.masked = main.masked.clone();
                        copy.masked.extend(main.hidden.iter().cloned());
                        copy
                    });
                    let place = Setup {
                        rules,
                        sandbox,
                        ..setup.clone()
                    };
                    let session_dir = new_session(&workspace)?;
                    let agent = session_in(&place, dir, None, budget.clone(), &session_dir)?;
                    run_attempt(agent, &session_dir, &budget, &total, deadline, prompt)
                };
                drop(runner);
                climb.run_rounds(parallel, &in_copy, &mut show)?
            } else if carries {
                climb.run_carried(&mut *runner, &mut show)?
            } else {
                climb.run(&mut *runner, &mut show)?
            };

            println!();
            for line in climb::closing_lines(&report, goal, &record) {
                println!("{line}");
            }
            if matches!(report.ended, Ended::AllowanceUsedUp | Ended::OutOfTime) {
                leave(2);
            }
            if report.ended == Ended::Stopped {
                leave(130);
            }
        }
        Cmd::Snapshot => {
            let store = store_of(&workspace)?;
            println!("{}", store.snapshot(&workspace)?);
        }
        Cmd::Restore { id } => {
            let store = store_of(&workspace)?;
            let id = store.resolve(&id)?;
            let undone = store.restore_keeping(&id, &workspace)?;
            report_restore(&id, &undone);
        }
        Cmd::Fork { id, dest } => {
            let store = store_of(&workspace)?;
            let id = store.resolve(&id)?;
            let count = store.materialize(&id, &dest)?;
            println!(
                "Wrote {count} file(s) from {} to {}",
                short_id(&id),
                dest.display()
            );
        }
        Cmd::Allowed { forget } => {
            let allowed = Allowed::for_workspace(home::dir().as_deref(), &workspace)?;
            if let Some(number) = forget {
                match allowed.forget(number)? {
                    Some(rule) => println!("Forgotten: {}.", rule.label()),
                    None => bail!("there is no entry {number} in the list"),
                }
            }
            say_allowed(&allowed);
        }
        Cmd::Memory { forget } => {
            let Some(home) = home::dir() else {
                bail!("no home folder was found, so there is nowhere notes are kept");
            };
            if let Some(number) = forget {
                match ibexx::memory::forget(&home, &workspace, number)? {
                    Some(note) => println!("Forgotten: {note}"),
                    None => bail!("there is no note {number} in the list"),
                }
            }
            say_memory(&workspace);
        }
        Cmd::Skills => {
            say_skills(&workspace)?;
        }
        Cmd::Topo {
            name,
            file,
            limit,
            graph,
            facts,
            trace,
            reach,
        } => {
            use ibexx::tools::Tool;
            let args = serde_json::json!({"name": name, "file": file, "limit": limit});
            let ctx = ToolCtx::new(&workspace).with_data(home::project_data(&workspace));
            // what the app asks of the map, printed as it gets it
            let of = file
                .as_deref()
                .filter(|_| facts || reach || trace.is_some());
            if graph {
                let map = ibexx::topo::Map::build(&ctx)?;
                let shown = map.graph(ibexx::topo::GRAPH_FILES);
                println!("{}", serde_json::to_string(&shown)?);
            } else if let Some(path) = of {
                let said = if let Some(to) = &trace {
                    serde_json::to_string(&ibexx::topo::trace(&ctx, path, to)?)?
                } else if reach {
                    serde_json::to_string(&ibexx::topo::reached(&ctx, path)?)?
                } else {
                    serde_json::to_string(&ibexx::topo::file_facts(&ctx, path)?)?
                };
                println!("{said}");
            } else {
                let map = ibexx::topo::Topo.run(&ctx, &args)?;
                println!("{}", map.trim_end());
            }
        }
        Cmd::Sessions => {
            say_sessions(&workspace);
        }
        Cmd::Settings => {
            let home = home::dir();
            match settings::file(home.as_deref()) {
                None => println!("No home folder was found, so there is no settings file."),
                Some(path) => {
                    let set = settings::load(home.as_deref())?;
                    if path.exists() {
                        println!("Settings file: {}", path.display());
                        println!("{}", serde_json::to_string_pretty(&set)?);
                    } else {
                        println!("Settings file: {} (not there yet)", path.display());
                        println!("Put in it what you would otherwise pass as flags, such as:");
                        // written out from the real thing, so the example is always valid
                        let example = Settings {
                            provider: Some("anthropic".to_string()),
                            model: Some("claude-opus-5-5".to_string()),
                            allow: Some(vec!["read".to_string(), "write".to_string()]),
                            ..Settings::default()
                        };
                        println!("{}", serde_json::to_string_pretty(&example)?);
                    }
                    println!("A flag on the command line wins over the file.");
                }
            }
        }
        Cmd::Diff { path, since } => {
            let store = store_of(&workspace)?;
            let id = match since {
                Some(id) => store.resolve(&id)?,
                None => {
                    // what `ibexx undo` would go back to: the folder as the
                    // latest session found it
                    let session = active_session(&workspace).context(
                        "there is no session to compare with. `ibexx diff --since <id>` compares with a save point",
                    )?;
                    EventLog::read(&session.join("events.jsonl"))?
                        .into_iter()
                        .find_map(|record| match record.event {
                            Event::Snapshot { id, .. } => Some(id),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            anyhow!("the latest session took no save point, so there is nothing to compare with")
                        })?
                }
            };
            let diff = store.changed_since(&id, &workspace)?;
            // however the path was typed: `.\src\a.rs` is `src/a.rs` to a save point
            let only = path.as_ref().map(|path| store.key_for(&id, path));
            let mut paths: Vec<&String> = diff
                .changed
                .iter()
                .chain(&diff.added)
                .chain(&diff.removed)
                .filter(|file| only.as_ref().is_none_or(|only| *file == only))
                .collect();
            paths.sort();
            let (mut added, mut removed) = (0, 0);
            for file in &paths {
                let change = store.file_change(&id, &workspace, file)?;
                added += change.added;
                removed += change.removed;
                if change.binary {
                    println!("{file}: {}, not text or too long to show", change.state);
                } else if change.hunks.is_empty() && change.state == "changed" {
                    // every line reads the same and the file is not the same:
                    // listed with nothing under it, it looked like a mistake
                    println!("{file}: only its line endings or its last line break changed");
                } else {
                    print!("{}", ibexx::diff::unified(file, &change.hunks));
                }
            }
            match paths.len() {
                0 => println!("Nothing has changed since save point {}.", short_id(&id)),
                1 => println!(
                    "1 file changed, +{added} -{removed}, since save point {}.",
                    short_id(&id)
                ),
                n => println!(
                    "{n} files changed, +{added} -{removed}, since save point {}.",
                    short_id(&id)
                ),
            }
        }
        Cmd::Sandbox { action } => sandbox_cmd(action)?,
        Cmd::Update => {
            let program = std::env::current_exe().context("finding this program")?;
            match ibexx::update::update(&program)? {
                ibexx::update::Updated::Latest(version) => {
                    println!("Ibexx {version} is the latest.")
                }
                ibexx::update::Updated::To { from, to } => {
                    println!("Ibexx {to} is installed, in place of {from}.")
                }
            }
        }
        Cmd::Login { provider } => {
            if provider != "chatgpt" {
                bail!("`login` takes chatgpt; other providers take an API key");
            }
            let file = auth::auth_file()?;
            let endpoints = auth::Endpoints::chatgpt();
            let account = auth::sign_in(&auth::SignIn {
                endpoints: &endpoints,
                file: &file,
                port: auth::USUAL_PORT,
                show: &|url| {
                    eprintln!("Open this page to sign in with ChatGPT:\n\n{url}\n");
                    open_browser(url);
                },
                wait: Duration::from_secs(600),
            })?;
            println!(
                "Signed in{}.",
                account
                    .email
                    .as_deref()
                    .map(|email| format!(" as {email}"))
                    .unwrap_or_default()
            );
            match auth::models(&endpoints, account.access_token.as_deref().unwrap_or("")) {
                Ok(models) if !models.is_empty() => {
                    println!("Models on this plan:");
                    for (slug, name) in models {
                        println!("  {slug}  ({name})");
                    }
                }
                Ok(_) => println!("This plan lists no models."),
                Err(error) => eprintln!("ibexx: the list of models could not be read: {error:#}"),
            }
        }
        Cmd::Logout { provider } => {
            if provider != "chatgpt" {
                bail!("`logout` takes chatgpt");
            }
            let file = auth::auth_file()?;
            if !auth::load(&file)?.is_some_and(|account| account.signed_in()) {
                println!("Not signed in.");
            } else if auth::sign_out(&auth::Endpoints::chatgpt(), &file)? {
                println!("Signed out.");
            } else {
                println!("Signed out on this machine. OpenAI could not be reached to end the sign-in there; it ends on its own within 30 days, or sooner from the ChatGPT settings.");
            }
        }
        Cmd::Undo { last, all } => {
            let store = store_of(&workspace)?;
            let session = active_session(&workspace)?;
            let records = EventLog::read(&session.join("events.jsonl"))?;
            // the last run: what the log holds after the end of the one
            // before it. a conversation that was carried on began days ago,
            // and going back to its start also took away what other
            // sessions and the person's own hands had done since.
            let ends: Vec<usize> = records
                .iter()
                .enumerate()
                .filter(|(_, record)| matches!(record.event, Event::SessionEnd { .. }))
                .map(|(at, _)| at)
                .collect();
            let ended = records
                .last()
                .is_some_and(|record| matches!(record.event, Event::SessionEnd { .. }));
            // the end that closes the last run is not the one before it
            let before = if ended {
                ends.iter().rev().nth(1)
            } else {
                ends.last()
            };
            let last_run = &records[before.map_or(0, |at| at + 1)..];
            let point =
                |records: &[ibexx::eventlog::Record], wanted: Option<&str>, newest: bool| {
                    let mut matching = records.iter().filter_map(|r| match &r.event {
                        Event::Snapshot { id, label } if wanted.is_none_or(|w| label == w) => {
                            Some(id.clone())
                        }
                        _ => None,
                    });
                    if newest {
                        matching.next_back()
                    } else {
                        matching.next()
                    }
                };
            let found = if last {
                point(&records, Some(SAVE_POINT), true)
            } else if all {
                point(&records, Some(START_POINT), false)
            } else {
                // the first save point of the last run, whatever it is called:
                // the folder as it was before that run changed anything
                point(last_run, None, false)
            };
            let id = found.ok_or_else(|| {
                if last || all {
                    anyhow!(
                        "the latest session recorded no such save point, so there is nothing to undo. After a climb, use `ibexx restore <id>` with an id from `ibexx log --climb`"
                    )
                } else {
                    anyhow!(
                        "the last run changed no file, so there is nothing to undo. `ibexx undo --all` goes back to where the whole conversation began"
                    )
                }
            })?;
            let undone = store.restore_keeping(&id, &workspace)?;
            report_restore(&id, &undone);
        }
        Cmd::Log {
            session,
            climb,
            plan,
        } => {
            if climb {
                let dir = latest_dir(&climbs_dir(&workspace), "climbs")?;
                for event in climb::read_log(&dir.join("climb.jsonl"))? {
                    println!("{}", climb::describe(&event));
                }
                return Ok(());
            }
            let dir = match session {
                // by its number in `ibexx sessions` or by its name, as run and chat take it
                Some(which) => sessions::pick(home::dir().as_deref(), &workspace, &which)?.dir,
                None => active_session(&workspace)?,
            };
            let records = EventLog::read(&dir.join("events.jsonl"))?;
            if plan {
                let lines = ibexx::status::Tracker::of(&records).lines();
                if lines.is_empty() {
                    println!("The agent set no plan in this session.");
                }
                for line in lines {
                    println!("{line}");
                }
                return Ok(());
            }
            for record in records {
                println!("{:>4}  {}", record.seq, describe(&record.event));
            }
        }
    }
    Ok(())
}

/// Open a page in the person's browser if this machine has a way to. The
/// address is printed either way, so nothing depends on this working.
fn open_browser(url: &str) {
    if std::env::var_os("IBEXX_NO_BROWSER").is_some() {
        return;
    }
    // inside WSL the browser is the Windows one, reached the Windows way
    let wsl = Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists();
    let mut command = if cfg!(target_os = "windows") || wsl {
        let mut c = std::process::Command::new(if wsl { "rundll32.exe" } else { "rundll32" });
        c.arg("url.dll,FileProtocolHandler");
        c
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    let _ = command
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn report_restore(id: &str, undone: &Undone) {
    let diff = &undone.diff;
    println!(
        "Restored {}: {} file(s) rewritten, {} brought back, {} removed.",
        short_id(id),
        diff.changed.len(),
        diff.added.len(),
        diff.removed.len()
    );
    // by name: a restore puts the whole folder back, and a file the person
    // made since goes with it. they should see that it did.
    let named = [
        ("rewritten", &diff.changed),
        ("brought back", &diff.added),
        ("removed", &diff.removed),
    ];
    let mut shown = 0;
    for (what, files) in named {
        for file in files {
            if shown == 20 {
                println!("  and {} more", diff.len() - shown);
                break;
            }
            println!("  {what}  {file}");
            shown += 1;
        }
        if shown == 20 && diff.len() > shown {
            break;
        }
    }
    if !diff.is_empty() {
        println!(
            "What was there before is kept. `ibexx restore {}` brings it back.",
            short_id(&undone.kept)
        );
    }
}

/// The start of a save point's id, as it is shown and can be typed.
fn short_id(id: &str) -> &str {
    // by letters, not bytes: an id from a log that came with a folder need not be plain
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

/// The question put to the person about one call, with what "always" would
/// remember spelled out.
fn ask_line(tool: &str, args: &Value, effect: Effect, allowed: &Allowed) -> String {
    let always = match allowed.file().and(Rule::for_call(tool, args)) {
        Some(rule) => format!(" / [a]lways for {} in this project", rule.label()),
        // nowhere to keep it, or nothing that could be kept: not offered
        None => String::new(),
    };
    // a language server: said as what it is, not as a tool with arguments
    if let Some(program) = tool.strip_prefix(ibexx::lsp::GATE_NAME) {
        return format!(
            "ibexx: start the language server `{}` to check edits? {} [y]es{always} / [N]o ",
            printable(program.trim()),
            ibexx::lsp::GATE_NOTE
        );
    }
    format!(
        "ibexx: allow `{}` ({effect}) with {}? [y]es{always} / [N]o ",
        printable(tool),
        printable(&args.to_string())
    )
}

/// What the person answered. "always" is written down before it counts.
fn answered(answer: &str, tool: &str, args: &Value, allowed: &Allowed) -> bool {
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => true,
        "a" | "always" => {
            let Some(rule) = Rule::for_call(tool, args) else {
                eprintln!("ibexx: allowed this once. A call of this kind is not remembered.");
                return true;
            };
            match allowed.add(rule.clone()) {
                Ok(()) => eprintln!(
                    "ibexx: remembered for this project: {}. `ibexx allowed` lists what is remembered.",
                    rule.label()
                ),
                Err(error) => {
                    eprintln!("ibexx: allowed this once. It could not be remembered: {error:#}")
                }
            }
            true
        }
        _ => false,
    }
}

/// What is typed at the terminal, read by a thread of its own. Read
/// straight from the terminal, a line typed while a command ran was still
/// waiting there when the next question came, and answered it: a second
/// `y`, typed a step ahead, ran a command nobody had been asked about.
/// Whether the reading began with this call.
fn typed() -> (&'static Mutex<mpsc::Receiver<String>>, bool) {
    static LINES: OnceLock<Mutex<mpsc::Receiver<String>>> = OnceLock::new();
    let mut began = false;
    let lines = LINES.get_or_init(|| {
        began = true;
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Mutex::new(lines)
    });
    (lines, began)
}

fn prompt_approver(allowed: Arc<Allowed>) -> Approver {
    Arc::new(move |tool, args, effect| {
        let (lines, began) = typed();
        // one question at a time: the attempts of a climb that run side by
        // side ask through the same terminal
        let lines = lines.lock().expect("terminal lock poisoned");
        eprint!("{}", ask_line(tool, args, effect, &allowed));
        let _ = io::stderr().flush();
        if began {
            // what was typed before the first question is only now being read
            thread::sleep(Duration::from_millis(150));
        }
        // only what is typed from here on answers this question
        while lines.try_recv().is_ok() {}
        let answer = lines.recv().unwrap_or_default();
        answered(&answer, tool, args, &allowed)
    })
}

fn sessions_dir(workspace: &Path) -> PathBuf {
    home::project_data(workspace).join("sessions")
}

fn climbs_dir(workspace: &Path) -> PathBuf {
    home::project_data(workspace).join("climbs")
}

/// Create a new directory under `parent`, named so that names sort by time.
/// The save points of a workspace, with the person's own Ibexx folder to
/// remember in what its files looked like when they were last read.
fn store_of(workspace: &Path) -> Result<Store> {
    Ok(Store::kept_in(home::project_data(workspace), workspace)?
        .remembering_for(home::dir().as_deref(), workspace))
}

/// A new session folder, counted as the person's own from the start: `undo`,
/// `log` and `diff` look only at those.
fn new_session(workspace: &Path) -> Result<PathBuf> {
    let dir = stamped_dir(&sessions_dir(workspace))?;
    sessions::claim(home::dir().as_deref(), workspace, &dir)?;
    Ok(dir)
}

fn stamped_dir(parent: &Path) -> Result<PathBuf> {
    fs::create_dir_all(parent)?;
    let mut ms = ibexx::eventlog::now_ms();
    loop {
        let dir = parent.join(format!("{ms:013}-{}", std::process::id()));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            // Two in the same millisecond: take the next free name.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => ms += 1,
            Err(error) => return Err(error).with_context(|| format!("creating {}", dir.display())),
        }
    }
}

fn latest_dir(root: &Path, what: &str) -> Result<PathBuf> {
    let mut names: Vec<String> = fs::read_dir(root)
        .with_context(|| format!("no {what} yet in {}", root.display()))?
        .filter_map(|d| d.ok())
        .filter(|d| d.path().is_dir())
        .map(|d| d.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let last = names.pop().ok_or_else(|| anyhow!("no {what} yet"))?;
    Ok(root.join(last))
}

/// Say which rules files this session starts with, so the person can see
/// that theirs were found.
fn say_rules(agent: &Agent) {
    if let Some(standing) = agent.standing.as_ref().filter(|s| !s.from.is_empty()) {
        eprintln!("ibexx: rules from {}", standing.from.join(" and "));
    }
}

/// `--sandbox` holds scoring commands and an external agent. With the built-in
/// agent alone there is nothing for it to hold. Taking the flag in silence
/// would let a person believe the shell tool runs inside it, so it is refused.
#[cfg(windows)]
fn sandbox_cmd(action: SandboxCmd) -> Result<()> {
    use ibexx::sandbox::windows;
    match action {
        SandboxCmd::Setup { admin: true } => windows::admin_setup(),
        SandboxCmd::Setup { admin: false } => windows::setup(),
        SandboxCmd::Remove { admin: true } => windows::admin_remove(),
        SandboxCmd::Remove { admin: false } => windows::remove(),
    }
}

#[cfg(not(windows))]
fn sandbox_cmd(action: SandboxCmd) -> Result<()> {
    // the admin part exists on Windows only
    let (SandboxCmd::Setup { admin } | SandboxCmd::Remove { admin }) = action;
    if admin {
        bail!("--admin is for Windows");
    }
    if Sandbox::available() {
        println!("Nothing to set up: {} is here.", Sandbox::backend());
    } else {
        println!("Nothing for Ibexx to set up: {}.", Sandbox::how_to_get());
    }
    Ok(())
}

fn no_sandbox_here(args: &AgentArgs) -> Result<()> {
    if args.sandbox || !args.sandbox_hide.is_empty() {
        bail!("--sandbox would do nothing here: it holds scoring commands and an external agent (--agent). Drop the flag. To keep paths away from the built-in agent use --hide and --protect: with --hide its shell tool runs in the sandbox by itself, where this machine has one");
    }
    Ok(())
}

/// The session that was worked in last: the one whose log has the newest
/// entry. That is not always the one made last. A conversation that is
/// carried on is older than a session started after it, and `undo` and `log`
/// are about what was just done: a run ends by saying that `ibexx undo`
/// reverts it.
fn active_session(workspace: &Path) -> Result<PathBuf> {
    let root = sessions_dir(workspace);
    let home = home::dir();
    // a folder nobody has run in has no sessions folder either. what the
    // system said of the missing folder, and where it would be, meant
    // nothing to the person
    let Ok(listed) = fs::read_dir(&root) else {
        bail!("no sessions yet in this folder: `ibexx run` or `ibexx chat` starts one");
    };
    let dirs: Vec<PathBuf> = listed
        .filter_map(|d| d.ok())
        .map(|d| d.path())
        .filter(|path| path.is_dir())
        .collect();
    // only a session of the person's own. one that came with the folder,
    // its log dated years ahead, was taken for the one just worked in, and
    // `ibexx undo` put the folder back to a save point nobody here made.
    let mut sessions: Vec<(u64, PathBuf)> = dirs
        .iter()
        .filter(|path| {
            path.file_name().is_some_and(|name| {
                sessions::is_own(home.as_deref(), workspace, &name.to_string_lossy())
            })
        })
        .map(|path| {
            let log = path.join("events.jsonl");
            // never later than the log was last written
            let written = fs::metadata(&log)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .map_or(u64::MAX, |since| since.as_millis() as u64);
            (last_entry_ms(&log).min(written), path.clone())
        })
        .collect();
    // between two with the same moment the name decides, which sorts by time
    sessions.sort();
    sessions.pop().map(|(_, path)| path).ok_or_else(|| {
        if dirs.is_empty() {
            anyhow!("no sessions yet in this folder: `ibexx run` or `ibexx chat` starts one")
        } else {
            anyhow!(
                "no session of yours in this workspace. {} came with the folder or were made before sessions were told apart: `ibexx sessions` shows those that can be carried on",
                dirs.len()
            )
        }
    })
}

/// When a log's last entry was written, in milliseconds. Zero for a log
/// that is missing or holds nothing readable.
fn last_entry_ms(log: &Path) -> u64 {
    use std::io::{Read, Seek, SeekFrom};
    let stamp = |text: &str| {
        text.lines().rev().find_map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .and_then(|entry| entry.get("ts_ms").and_then(|ms| ms.as_u64()))
        })
    };
    // the end of the file is enough, unless one entry is longer than this
    const TAIL: u64 = 256 * 1024;
    let tail = fs::File::open(log).ok().and_then(|mut file| {
        let size = file.metadata().ok()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(TAIL))).ok()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        stamp(&String::from_utf8_lossy(&bytes))
    });
    tail.or_else(|| fs::read_to_string(log).ok().and_then(|text| stamp(&text)))
        .unwrap_or(0)
}

/// Say each check and verdict of the goal loop as it comes, and a stronger
/// model taking over.
fn say_rounds(agent: &Agent) {
    let under_way = Arc::new(std::sync::atomic::AtomicBool::new(false));
    agent.log.observe(move |event| match event {
        Event::Check {
            round,
            command,
            code,
            passed,
            ..
        } => {
            under_way.store(true, Ordering::Relaxed);
            match (passed, code) {
                (true, _) => eprintln!("ibexx: round {round}: `{command}` passed"),
                (false, Some(code)) => {
                    eprintln!(
                        "ibexx: round {round}: `{command}` failed (exit {code}), back to the agent"
                    )
                }
                (false, None) => {
                    eprintln!("ibexx: round {round}: `{command}` failed, back to the agent")
                }
            }
        }
        Event::Review {
            round,
            passed,
            said,
        } => {
            under_way.store(true, Ordering::Relaxed);
            if *passed {
                eprintln!("ibexx: round {round}: the reviewer says PASS");
            } else {
                eprintln!(
                    "ibexx: round {round}: the reviewer says FAIL: {}",
                    short(said, 160)
                );
            }
        }
        Event::RoundUndone { round, kept, .. } => {
            eprintln!(
                "ibexx: round {round}: its changes broke a check that passed before and were undone (kept as save point {})",
                short_id(kept)
            );
        }
        Event::Model { name } if under_way.load(Ordering::Relaxed) => {
            eprintln!("ibexx: going on with {name}");
        }
        _ => {}
    });
}

fn short(text: &str, max: usize) -> String {
    let one_line = text.replace('\n', " ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        format!("{}...", one_line.chars().take(max).collect::<String>())
    }
}

fn describe(event: &Event) -> String {
    match event {
        Event::SessionStart { task, .. } => format!("start     {}", short(task, 90)),
        Event::UserMessage { text, .. } => format!("user      {}", short(text, 90)),
        Event::ModelResponse {
            text,
            tool_calls,
            usage,
            model,
            ..
        } => format!(
            "model     {}{} call(s), {} tokens{}{}",
            // a fallback that answered in place of the model picked
            model
                .as_deref()
                .map(|name| format!("[{name}] "))
                .unwrap_or_default(),
            tool_calls.len(),
            usage.total(),
            match usage.cache_read_tokens {
                0 => String::new(),
                read => format!(" ({read} from cache)"),
            },
            text.as_deref()
                .map(|t| format!(": {}", short(t, 70)))
                .unwrap_or_default()
        ),
        Event::GateDecision {
            tool,
            effect,
            decision,
            ..
        } => format!("gate      {tool} [{effect}] -> {decision:?}"),
        Event::ToolResult {
            tool,
            ok,
            output,
            ms,
            ..
        } => format!(
            "tool      {tool} {} in {ms} ms: {}",
            if *ok { "ok" } else { "failed" },
            short(output, 70)
        ),
        Event::Snapshot { id, label } => format!("snapshot  {} ({label})", &id[..12.min(id.len())]),
        Event::Rechecked { command, ok, ms } => format!(
            "recheck   {} in {ms} ms: {}",
            if *ok { "passed" } else { "failed" },
            short(command, 70)
        ),
        Event::SavePointsOff { files } => {
            format!("snapshot  off: {files} files, more than one save point holds")
        }
        Event::BudgetExceeded { reason } => format!("budget    {reason}"),
        Event::Pruned { outputs, chars } => format!(
            "shorten   the output of {outputs} older tool call(s) dropped, {chars} characters, no model asked"
        ),
        Event::Compacted {
            summarized: 0,
            usage,
            ..
        } => format!(
            "shorten   a summary was asked for and none came, {} tokens",
            usage.total()
        ),
        Event::Compacted {
            summarized,
            kept,
            usage,
        } => format!(
            "shorten   {summarized} message(s) put into a summary, {kept} kept, {} tokens",
            usage.total()
        ),
        Event::ToolSpent {
            tool,
            usage,
            searches,
            ..
        } => format!(
            "spent     {tool} used {} tokens in a request of its own, {searches} search(es)",
            usage.total()
        ),
        Event::Rules {
            from,
            chars,
            changed,
        } => format!(
            "rules     {} from {}, {chars} characters",
            if *changed {
                "changed, read again"
            } else {
                "read"
            },
            if from.is_empty() {
                "no file (they were removed)".to_string()
            } else {
                from.join(" and ")
            }
        ),
        Event::Unknown => "?         an entry written by a later version of Ibexx".to_string(),
        Event::PictureRefused { reason, .. } => {
            format!("picture   taken back out, the model's API refused it: {reason}")
        }
        Event::Model { name } => format!("model     {name}"),
        Event::Ran { command, code, .. } => format!(
            "ran       ! {command}  ({})",
            code.map_or("no exit code".to_string(), |code| format!("exit {code}"))
        ),
        Event::Gate { row, open } => format!(
            "gate      the person set {row} to {}",
            if *open {
                "run without asking"
            } else {
                "ask first"
            }
        ),
        Event::Check {
            round,
            command,
            code,
            passed,
            ..
        } => format!(
            "check     round {round}: {} {}",
            short(command, 70),
            match (passed, code) {
                (true, _) => "passed".to_string(),
                (false, Some(code)) => format!("failed, exit {code}"),
                (false, None) => "failed, no exit code".to_string(),
            }
        ),
        Event::RoundUndone {
            round, to, kept, ..
        } => format!(
            "undone    round {round}: back to {}, the round kept as {}",
            short_id(to),
            short_id(kept)
        ),
        Event::Review {
            round,
            passed,
            said,
        } => format!(
            "review    round {round}: {}{}",
            if *passed { "PASS" } else { "FAIL" },
            if said.trim().is_empty() {
                String::new()
            } else {
                format!(", {}", short(said, 80))
            }
        ),
        Event::SessionEnd { reason } => format!("end       {reason}"),
    }
}
