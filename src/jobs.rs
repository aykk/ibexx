//! Shell commands that run in the background: a dev server, a long build, a
//! watcher. `shell` with `background` starts one and answers at once with
//! its number; `job_output` reads what it printed since the last look;
//! `job_stop` ends it. When one ends by itself the agent is told at its next
//! step. All of them end when Ibexx does, and after each attempt of a climb.

use crate::effects::Effect;
use crate::tools::{shell, str_arg, tree::Tree, u64_arg, windowless, Tool, ToolCtx};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// A job's time limit when none is given, as in Claude Code's unattended runs.
pub const DEFAULT_LIMIT: u64 = 30 * 60;
/// The longest a job may be given.
pub const MAX_LIMIT: u64 = 2 * 60 * 60;
/// How many may run at once.
pub const MAX_RUNNING: usize = 8;
/// What is kept of a job's output: the latest this many bytes.
const KEPT: usize = 1 << 20;
/// What one read hands the model, at most.
const SHOWN: usize = 30_000;
/// The longest `job_output` waits for more.
const MAX_WAIT: u64 = 60;

struct Job {
    id: usize,
    /// the folder of the agent that started it. climb attempts run side by
    /// side, each in a folder of its own, and each ends and hears of its own
    owner: PathBuf,
    command: String,
    tree: Option<Arc<Tree>>,
    output: Arc<Mutex<Output>>,
    /// the exit code once it ended; None inside for a signal or a stop
    ended: Arc<Mutex<Option<Option<i32>>>>,
    /// set when it was ended from here: by job_stop, its limit, or Ibexx ending
    stopped: Arc<Mutex<Option<&'static str>>>,
    /// whether the agent has been told it ended
    told: bool,
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    /// how many bytes were dropped from the front to keep within KEPT
    dropped: usize,
    /// up to where, counted from the very first byte, the agent has read
    read_to: usize,
}

static JOBS: LazyLock<Mutex<Vec<Job>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn running(jobs: &[Job]) -> usize {
    jobs.iter()
        .filter(|job| job.ended.lock().expect("job lock").is_none())
        .count()
}

/// Start `command` in the background in `ctx`'s workspace. Returns its number.
pub fn start(ctx: &ToolCtx, command: &str, limit: Duration) -> Result<usize> {
    let mut jobs = JOBS.lock().expect("jobs lock");
    if running(&jobs) >= MAX_RUNNING {
        bail!("{MAX_RUNNING} background jobs are running already; stop one with job_stop first");
    }
    // in the sandbox when the run has one, as the shell's other commands are
    let mut builder = match &ctx.sandbox {
        Some(sandbox) => sandbox.wrap(&ctx.workspace, command),
        None => {
            let mut plain = Command::new(shell());
            plain.arg("-c").arg(command);
            plain
        }
    };
    // the agent's command: started without the provider's key
    crate::tools::without_keys(&mut builder)
        .current_dir(&ctx.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = windowless(&mut builder).spawn().map_err(|e| {
        anyhow!(if cfg!(windows) {
            format!(
                "starting a shell: on Windows this needs Git for Windows, which brings `sh` ({e})"
            )
        } else {
            format!("starting shell: {e}")
        })
    })?;
    let tree = Tree::of(&child).map(Arc::new);
    let output = Arc::new(Mutex::new(Output::default()));
    // how many of the two pipes are read to their end
    let drained = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for pipe in [
        Box::new(child.stdout.take().expect("piped")) as Box<dyn Read + Send>,
        Box::new(child.stderr.take().expect("piped")),
    ] {
        let (into, drained) = (output.clone(), drained.clone());
        let mut pipe = pipe;
        thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut out = into.lock().expect("output lock");
                out.bytes.extend_from_slice(&chunk[..n]);
                if out.bytes.len() > KEPT {
                    let cut = out.bytes.len() - KEPT;
                    out.bytes.drain(..cut);
                    out.dropped += cut;
                }
            }
            drained.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
    }
    let ended = Arc::new(Mutex::new(None));
    let stopped = Arc::new(Mutex::new(None));
    let (done, finished) = mpsc::channel::<()>();
    {
        let ended = ended.clone();
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            // the last of what it printed is read before it counts as ended. a
            // program it left running can hold a pipe open, so not for long.
            let until = Instant::now() + Duration::from_millis(500);
            while drained.load(std::sync::atomic::Ordering::SeqCst) < 2 && Instant::now() < until {
                thread::sleep(Duration::from_millis(10));
            }
            *ended.lock().expect("job lock") = Some(code);
            let _ = done.send(());
        });
    }
    let id = jobs.len() + 1;
    // its time limit, and how much memory it may hold: ended from here when
    // it passes either
    {
        let (stopped, pid_tree) = (stopped.clone(), tree.clone());
        thread::spawn(move || {
            let until = Instant::now() + limit;
            let most = crate::tools::command_memory();
            loop {
                let left = until.saturating_duration_since(Instant::now());
                match finished.recv_timeout(left.min(Duration::from_millis(500))) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    // it ended by itself
                    _ => return,
                }
                let over = most
                    .zip(pid_tree.as_ref().and_then(|tree| tree.held()))
                    .is_some_and(|(most, held)| held > most);
                if over || Instant::now() >= until {
                    *stopped.lock().expect("job lock") = Some(if over {
                        "it held more memory than a command may"
                    } else {
                        "its time limit passed"
                    });
                    if let Some(tree) = pid_tree {
                        tree.kill();
                    }
                    return;
                }
            }
        });
    }
    jobs.push(Job {
        id,
        owner: ctx.workspace.clone(),
        command: command.to_string(),
        tree,
        output,
        ended,
        stopped,
        told: false,
    });
    Ok(id)
}

/// How a job stands, in words.
fn state(job: &Job) -> String {
    let stopped = *job.stopped.lock().expect("job lock");
    match (*job.ended.lock().expect("job lock"), stopped) {
        (None, _) => "still running".to_string(),
        (Some(_), Some(why)) => format!("ended: {why}"),
        (Some(Some(code)), None) => format!("ended with exit status {code}"),
        (Some(None), None) => "ended by a signal".to_string(),
    }
}

/// What it printed since the agent last looked, the latest part when there is much.
fn unread(job: &Job) -> String {
    let mut out = job.output.lock().expect("output lock");
    let total = out.dropped + out.bytes.len();
    let from = out.read_to.max(out.dropped) - out.dropped;
    let mut text = String::new();
    if out.read_to < out.dropped {
        text.push_str("[earlier output was not kept]\n");
    }
    let new = String::from_utf8_lossy(&out.bytes[from..]).into_owned();
    out.read_to = total;
    match new.char_indices().rev().nth(SHOWN) {
        Some((at, _)) => {
            text.push_str("[only the latest part]\n");
            text.push_str(&new[at..]);
        }
        None => text.push_str(&new),
    }
    text
}

/// The jobs started in `workspace` that ended since the agent was last told,
/// each in a line or a few, for the agent's next step. Empty when none did.
pub fn news(workspace: &Path) -> Option<String> {
    let mut jobs = JOBS.lock().expect("jobs lock");
    let mut lines = Vec::new();
    for job in jobs.iter_mut().filter(|job| job.owner == workspace) {
        if job.told || job.ended.lock().expect("job lock").is_none() {
            continue;
        }
        job.told = true;
        let tail: String = {
            let out = job.output.lock().expect("output lock");
            let text = String::from_utf8_lossy(&out.bytes).into_owned();
            let lines: Vec<&str> = text.lines().rev().take(5).collect();
            lines.into_iter().rev().collect::<Vec<_>>().join("\n")
        };
        lines.push(format!(
            "Background job {} (`{}`) {}.{}",
            job.id,
            job.command,
            state(job),
            if tail.is_empty() {
                String::new()
            } else {
                format!(" Its last lines:\n{tail}")
            }
        ));
    }
    (!lines.is_empty()).then(|| {
        format!(
            "[From the harness, not typed by the person: {}]",
            lines.join("\n")
        )
    })
}

/// End every background job. Ibexx does this before it exits.
pub fn end_all() {
    end_where(|_| true);
}

/// End the background jobs started in `workspace`. A climb does this after
/// each attempt: a job is the work of the attempt that started it. Ending
/// them all stopped the server of an attempt still running beside it.
pub fn end_in(workspace: &Path) {
    end_where(|job| job.owner == workspace);
}

fn end_where(which: impl Fn(&Job) -> bool) {
    let jobs = JOBS.lock().expect("jobs lock");
    for job in jobs.iter().filter(|job| which(job)) {
        if job.ended.lock().expect("job lock").is_none() {
            job.stopped
                .lock()
                .expect("job lock")
                .get_or_insert("Ibexx ended it");
            if let Some(tree) = &job.tree {
                tree.kill();
            }
        } else {
            leftovers(job);
        }
    }
}

/// What a job that ended left running, such as `npm run dev &`: on Windows
/// the job object still holds it, and it is ended with the rest. Elsewhere
/// the shell's number may already be another program's, so nothing is sent.
fn leftovers(job: &Job) {
    if cfg!(windows) {
        if let Some(tree) = &job.tree {
            tree.kill();
        }
    }
}

fn job_id(args: &Value) -> Result<usize> {
    u64_arg(args, "id")
        .map(|id| id as usize)
        .ok_or_else(|| anyhow!("missing `id`"))
}

pub struct JobOutput;

impl Tool for JobOutput {
    fn name(&self) -> &str {
        "job_output"
    }
    fn description(&self) -> &str {
        "Read what a background job (shell with background: true) printed since you last looked, and whether it is still running. With wait_secs (at most 60), waits that long for it to end first."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "integer", "minimum": 1},
                "wait_secs": {"type": "integer", "minimum": 0, "maximum": MAX_WAIT}
            },
            "required": ["id"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let id = job_id(args)?;
        let wait = Duration::from_secs(u64_arg(args, "wait_secs").unwrap_or(0).min(MAX_WAIT));
        let until = Instant::now() + wait;
        loop {
            let over = {
                let jobs = JOBS.lock().expect("jobs lock");
                let job = jobs
                    .iter()
                    .find(|job| job.id == id && job.owner == ctx.workspace)
                    .ok_or_else(|| anyhow!("there is no background job {id}"))?;
                let done = job.ended.lock().expect("job lock").is_some();
                done
            };
            let halted = ctx
                .stop
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
            if over || halted || Instant::now() >= until {
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
        let mut jobs = JOBS.lock().expect("jobs lock");
        let job = jobs
            .iter_mut()
            .find(|job| job.id == id && job.owner == ctx.workspace)
            .ok_or_else(|| anyhow!("there is no background job {id}"))?;
        let text = unread(job);
        if job.ended.lock().expect("job lock").is_some() {
            job.told = true;
        }
        Ok(format!(
            "Job {id} (`{}`) is {}.\n{}",
            job.command,
            state(job),
            if text.is_empty() {
                "(nothing new printed)".to_string()
            } else {
                text
            }
        ))
    }
}

pub struct JobStop;

impl Tool for JobStop {
    fn name(&self) -> &str {
        "job_stop"
    }
    fn description(&self) -> &str {
        "End a background job and everything it started."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"id": {"type": "integer", "minimum": 1}},
            "required": ["id"]
        })
    }
    /// it ends only what the agent itself started in the background
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Write
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let id = job_id(args)?;
        let jobs = JOBS.lock().expect("jobs lock");
        let job = jobs
            .iter()
            .find(|job| job.id == id && job.owner == ctx.workspace)
            .ok_or_else(|| anyhow!("there is no background job {id}"))?;
        if job.ended.lock().expect("job lock").is_some() {
            leftovers(job);
            return Ok(format!("Job {id} had already ended: {}.", state(job)));
        }
        job.stopped
            .lock()
            .expect("job lock")
            .get_or_insert("stopped with job_stop");
        if let Some(tree) = &job.tree {
            tree.kill();
        }
        Ok(format!("Job {id} (`{}`) is stopped.", job.command))
    }
}

/// `shell` with `background`: the command's line and its limit from the call.
pub fn start_from(ctx: &ToolCtx, args: &Value) -> Result<String> {
    let command = str_arg(args, "command")?;
    let limit = u64_arg(args, "timeout_secs")
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let id = start(ctx, command, Duration::from_secs(limit))?;
    Ok(format!(
        "Started in the background as job {id}, with a time limit of {limit} seconds. Read what it prints with job_output (id {id}); end it with job_stop. You will be told when it ends."
    ))
}
