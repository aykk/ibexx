use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use ibexx::agent::{Agent, Stop, SAVE_POINT, START_POINT};
use ibexx::budget::Budget;
use ibexx::climb::{self, AttemptRun, Climb, Ended, Goal, Scorer};
use ibexx::effects::{Approver, Effect, Policy};
use ibexx::eventlog::{Event, EventLog};
use ibexx::model::{Model, OpenAiCompat, ScriptedModel};
use ibexx::snapshot::{Store, STORE_DIR};
use ibexx::tools::{PathRules, Registry, ToolCtx};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Parser)]
#[command(
    name = "ibexx",
    version,
    about = "An agent harness built for hill-climbing."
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
    /// Base URL of a chat-completions endpoint, such as http://localhost:11434/v1.
    #[arg(long)]
    base_url: Option<String>,
    /// Model name to request from the endpoint.
    #[arg(long)]
    model: Option<String>,
    /// Environment variable holding the API key, if the endpoint needs one.
    #[arg(long, default_value = "IBEXX_API_KEY")]
    api_key_env: String,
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
    /// A path the agent may not read or change. Repeatable. Switches the
    /// shell tool off, because a shell command could read it anyway.
    #[arg(long)]
    hide: Vec<String>,
    /// A path the agent may read but not change. Repeatable.
    #[arg(long)]
    protect: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the agent on a task.
    Run {
        task: String,
        #[command(flatten)]
        agent: AgentArgs,
    },
    /// Hill-climb: try a change, score it, keep it only if the score improves.
    Climb {
        task: String,
        /// Command that prints the score as a number on its last line of output.
        #[arg(long)]
        score: String,
        /// A second scoring command the agent never sees. It is measured at
        /// the start and for each kept attempt, and reported at the end.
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
        /// Stop after this many attempts in a row that were not kept.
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
        #[command(flatten)]
        agent: AgentArgs,
    },
    /// Take a save point of the workspace and print its id.
    Snapshot,
    /// Make the workspace match a save point.
    Restore { id: String },
    /// Write a save point out as a new, separate workspace.
    Fork { id: String, dest: PathBuf },
    /// Put the workspace back to how it was before the latest session started.
    Undo {
        /// Only revert the most recent turn that changed something.
        #[arg(long)]
        last: bool,
    },
    /// Show what a session did. Defaults to the latest session.
    Log {
        #[arg(long)]
        session: Option<String>,
        /// Show the latest climb instead: one line per attempt.
        #[arg(long)]
        climb: bool,
    },
}

fn main() {
    if let Err(error) = real_main() {
        eprintln!("ibexx: {error:#}");
        std::process::exit(1);
    }
}

/// Everything needed to start agents for one command.
struct Setup {
    model: Arc<dyn Model>,
    policy: Policy,
    tools: Registry,
    rules: PathRules,
    max_turns: usize,
}

fn setup(args: &AgentArgs, workspace: &Path, default_allow: &[Effect]) -> Result<Setup> {
    let model: Arc<dyn Model> = match (&args.script, &args.base_url, &args.model) {
        (Some(path), _, _) => Arc::new(ScriptedModel::from_file(path)?),
        (None, Some(url), Some(name)) => Arc::new(OpenAiCompat::new(
            url.clone(),
            name.clone(),
            std::env::var(&args.api_key_env).ok(),
        )),
        _ => bail!("give either --script <file>, or both --base-url and --model"),
    };
    let effects = match &args.allow {
        Some(names) => names
            .iter()
            .map(|s| s.parse::<Effect>().map_err(|e| anyhow!(e)))
            .collect::<Result<Vec<_>>>()?,
        None => default_allow.to_vec(),
    };
    let mut policy = Policy::allowing(effects);
    if args.yes {
        policy = policy.with_approver(Arc::new(|_, _, _| true));
    } else if io::stdin().is_terminal() {
        policy = policy.with_approver(prompt_approver());
    }
    let rules = PathRules::new(workspace, &args.hide, &args.protect)?;
    let mut tools = Registry::builtin();
    if rules.has_hidden() && tools.remove("shell") {
        eprintln!(
            "ibexx: the shell tool is off for this run, because a shell command could read the hidden paths."
        );
    }
    Ok(Setup {
        model,
        policy,
        tools,
        rules,
        max_turns: args.max_turns,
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
    let session_dir = stamped_dir(&sessions_dir(workspace))?;
    let log = Arc::new(EventLog::open(session_dir.join("events.jsonl"))?);
    let inbox = session_dir.join("inbox");
    fs::write(&inbox, "")?;
    let agent = Agent {
        model: setup.model.clone(),
        tools: setup.tools.clone(),
        policy: setup.policy.clone(),
        log,
        budget,
        ctx: ToolCtx::new(workspace).with_rules(setup.rules.clone()),
        store: store.cloned(),
        inbox: Some(inbox),
        max_turns: setup.max_turns,
    };
    Ok((agent, session_dir))
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let workspace = cli
        .workspace
        .canonicalize()
        .with_context(|| format!("workspace {} not found", cli.workspace.display()))?;

    match cli.command {
        Cmd::Run { task, agent: args } => {
            let setup = setup(&args, &workspace, &[Effect::Read])?;
            let store = Arc::new(Store::for_workspace(&workspace)?);
            let budget = Budget::new(args.max_tokens, args.max_tool_calls);
            let (agent, session_dir) =
                start_session(&setup, &workspace, Some(&store), budget.clone())?;
            let outcome = agent.run(&task)?;
            if let Some(text) = &outcome.text {
                println!("{text}");
            }
            let why = match &outcome.stop {
                Stop::Done => "done".to_string(),
                Stop::MaxTurns => "stopped at the turn limit".to_string(),
                Stop::Budget(reason) => format!("stopped: {reason}"),
            };
            eprintln!(
                "ibexx: {why} after {} turn(s), {} tokens, {} tool call(s). Session: {}",
                outcome.turns,
                budget.tokens_used(),
                budget.tool_calls_used(),
                session_dir.display()
            );
            if !outcome.save_points.is_empty() {
                eprintln!(
                    "ibexx: {} save point(s) taken. `ibexx undo` reverts this whole session; `ibexx undo --last` reverts only its last changing turn.",
                    outcome.save_points.len()
                );
            }
            if let (false, Some(start)) = (setup.rules.is_empty(), &outcome.start_point) {
                // The file tools refuse guarded paths, but an approved shell
                // command is not bound by them. Say so if one got through.
                let now = store.snapshot(&workspace)?;
                let diff = Store::diff(&store.manifest(start)?, &store.manifest(&now)?);
                let touched = setup.rules.guarded(
                    &workspace,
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
            if outcome.stop != Stop::Done {
                // Stopped before the model said it was finished.
                std::process::exit(2);
            }
        }
        Cmd::Climb {
            task,
            score,
            holdout,
            goal,
            attempts,
            min_delta,
            repeat,
            patience,
            target,
            score_timeout,
            climb_max_tokens,
            climb_max_tool_calls,
            agent: args,
        } => {
            let goal: Goal = goal.parse().map_err(|e: String| anyhow!(e))?;
            if min_delta < 0.0 {
                bail!("--min-delta cannot be negative");
            }
            let setup = setup(&args, &workspace, &[Effect::Read, Effect::Write])?;
            let store = Arc::new(Store::for_workspace(&workspace)?);
            let climb_dir = stamped_dir(&climbs_dir(&workspace))?;
            let record = climb_dir.join("climb.jsonl");
            let scorer = |command: String| Scorer {
                command,
                timeout: Duration::from_secs(score_timeout),
                repeat: repeat.max(1),
            };
            let climb = Climb {
                workspace: &workspace,
                store: &store,
                rules: &setup.rules,
                task,
                score: scorer(score),
                holdout: holdout.map(scorer),
                goal,
                attempts,
                min_delta,
                patience,
                target,
                log: Some(record.clone()),
            };

            let total = Budget::new(climb_max_tokens, climb_max_tool_calls);
            let mut runner = |_attempt: usize, prompt: &str| -> Result<AttemptRun> {
                let budget = total.child(args.max_tokens, args.max_tool_calls);
                let (agent, session_dir) = start_session(&setup, &workspace, None, budget.clone())?;
                let outcome = agent.run(prompt)?;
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
            };
            let mut show = |event: &climb::ClimbEvent| println!("{}", climb::describe(event));
            let report = climb.run(&mut runner, &mut show)?;

            println!();
            match report.best_attempt {
                Some(n) => println!(
                    "Best: attempt {n}, score {} (started at {}).",
                    climb::fmt_num(report.best_score),
                    climb::fmt_num(report.start_score.value)
                ),
                None => println!(
                    "No attempt beat the starting score of {}. The workspace is as it was.",
                    climb::fmt_num(report.start_score.value)
                ),
            }
            if let Some(start) = &report.start_holdout {
                match (report.best_attempt, report.best_holdout) {
                    (Some(_), Some(best)) => println!(
                        "Held-out check: {} at the start, {} for the best version.",
                        climb::fmt_num(start.value),
                        climb::fmt_num(best)
                    ),
                    (Some(_), None) => println!(
                        "Held-out check: {} at the start; it gave no score for the best version.",
                        climb::fmt_num(start.value)
                    ),
                    (None, _) => println!("Held-out check: {}.", climb::fmt_num(start.value)),
                }
            }
            if report.holdout_got_worse(goal) {
                println!(
                    "Warning: the score improved but the held-out check got worse. The gain may be fitted to the scoring command and may not carry over."
                );
            }
            if report.best_attempt.is_some() {
                println!(
                    "The workspace holds the best version. To go back to the start: ibexx restore {}",
                    &report.start_snapshot[..12]
                );
            }
            println!("Record: {}", record.display());
            if report.ended == Ended::AllowanceUsedUp {
                std::process::exit(2);
            }
        }
        Cmd::Snapshot => {
            let store = Store::for_workspace(&workspace)?;
            println!("{}", store.snapshot(&workspace)?);
        }
        Cmd::Restore { id } => {
            let store = Store::for_workspace(&workspace)?;
            let id = store.resolve(&id)?;
            let diff = store.restore(&id, &workspace)?;
            report_restore(&id, &diff);
        }
        Cmd::Fork { id, dest } => {
            let store = Store::for_workspace(&workspace)?;
            let id = store.resolve(&id)?;
            let count = store.materialize(&id, &dest)?;
            println!(
                "Wrote {count} file(s) from {} to {}",
                &id[..12],
                dest.display()
            );
        }
        Cmd::Undo { last } => {
            let store = Store::for_workspace(&workspace)?;
            let session = latest_dir(&sessions_dir(&workspace), "sessions")?;
            let records = EventLog::read(&session.join("events.jsonl"))?;
            let wanted = if last { SAVE_POINT } else { START_POINT };
            let mut matching = records.iter().filter_map(|r| match &r.event {
                Event::Snapshot { id, label } if label == wanted => Some(id.clone()),
                _ => None,
            });
            let found = if last {
                matching.next_back()
            } else {
                matching.next()
            };
            let id = found.ok_or_else(|| {
                anyhow!(
                    "the latest session recorded no such save point, so there is nothing to undo. After a climb, use `ibexx restore <id>` with an id from `ibexx log --climb`"
                )
            })?;
            let diff = store.restore(&id, &workspace)?;
            report_restore(&id, &diff);
        }
        Cmd::Log { session, climb } => {
            if climb {
                let dir = latest_dir(&climbs_dir(&workspace), "climbs")?;
                for event in climb::read_log(&dir.join("climb.jsonl"))? {
                    println!("{}", climb::describe(&event));
                }
                return Ok(());
            }
            let dir = match session {
                Some(name) => sessions_dir(&workspace).join(name),
                None => latest_dir(&sessions_dir(&workspace), "sessions")?,
            };
            for record in EventLog::read(&dir.join("events.jsonl"))? {
                println!("{:>4}  {}", record.seq, describe(&record.event));
            }
        }
    }
    Ok(())
}

fn report_restore(id: &str, diff: &ibexx::snapshot::Diff) {
    println!(
        "Restored {}: {} file(s) rewritten, {} brought back, {} removed.",
        &id[..12],
        diff.changed.len(),
        diff.added.len(),
        diff.removed.len()
    );
}

fn prompt_approver() -> Approver {
    Arc::new(|tool, args, effect| {
        eprint!("ibexx: allow `{tool}` ({effect}) with {args}? [y/N] ");
        let _ = io::stderr().flush();
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).is_err() {
            return false;
        }
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    })
}

fn sessions_dir(workspace: &Path) -> PathBuf {
    workspace.join(STORE_DIR).join("sessions")
}

fn climbs_dir(workspace: &Path) -> PathBuf {
    workspace.join(STORE_DIR).join("climbs")
}

/// Create a new directory under `parent`, named so that names sort by time.
fn stamped_dir(parent: &Path) -> Result<PathBuf> {
    fs::create_dir_all(parent)?;
    let mut ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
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
        Event::UserMessage { text } => format!("user      {}", short(text, 90)),
        Event::ModelResponse {
            text,
            tool_calls,
            usage,
        } => format!(
            "model     {} call(s), {} tokens{}",
            tool_calls.len(),
            usage.total(),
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
        Event::BudgetExceeded { reason } => format!("budget    {reason}"),
        Event::SessionEnd { reason } => format!("end       {reason}"),
    }
}
