//! The agent loop: one replaceable policy built on the kernel.
//!
//! Each turn the model proposes tool calls. Consecutive calls that are pure
//! reads run in parallel. Anything else runs in order, passes the gate, and is
//! preceded by a save point so the turn can be undone.

use crate::budget::{Budget, Exceeded};
use crate::effects::{Effect, Policy};
use crate::eventlog::{Event, EventLog};
use crate::model::{Completion, Live, Message, Model, Role, ToolSpec};
use crate::snapshot::{Store, TooManyFiles};
use crate::standing::Standing;
use crate::tools::{truncate, Image, Registry, ToolCall, ToolCtx, ToolOutput};
use anyhow::{anyhow, Result};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

/// It names what it runs in, and says what to do when asked. With no such
/// line a model that was asked ran 28 commands through the person's folders
/// to find out, and named another harness whose files it found there. Named
/// in passing ("a coding agent running in Ibexx"), a small model still said
/// it was not told, in 2 runs of 3: so it is said outright.
///
/// "How to work" is test Z3's guidance: on a small model it cut requests and
/// cost by about a fifth with no fixes lost (`benchmarks/rig/PREREG.md`). Its
/// last line there, stop when done, is the sentence above it here.
pub const SYSTEM_PROMPT: &str = concat!(
    "You are a coding agent working inside a project workspace. The harness you run in is \
Ibexx, version ",
    env!("CARGO_PKG_VERSION"),
    ", an open-source agent harness: asked what you are running in, say so, and do not search \
the disk for it. Use the tools to inspect and change files. Read before you edit. Reads are free and run in \
parallel, so ask for several at once. Actions that change things may be declined; if one is \
declined, say what you needed and stop. When the task is done, reply with a short summary and \
no tool calls. For work that will take more than about five tool calls, show the person where \
it stands with set_plan: the goal and the steps as you start, and again as steps are finished or \
the plan changes, always sent along with your other tool calls. When the work is finished, send \
the final plan, every step done, together with your closing words. A small job needs no plan. \
Note a choice you made on your own as `decided` on its step.\n\n\
How to work:\n\
- Use as few turns as you can. Each turn costs the person time and money.\n\
- Ask for everything you need in one reply: several reads, searches and edits at once.\n\
- Go straight to what the request names. Do not list folders or browse to get your bearings.\n\
- Do not read again what you have already read. Do not check an edit by reading the file back: \
the edit tool says where the change landed.\n\
- Make a change in one pass: every place that has to change, in one reply. Make the smallest \
change that does what was asked.\n\
- Check once, with the narrowest command that would show the change wrong: one test file, not \
the whole suite. Run it again only after you changed something.\n\
- Do not write a scratch file to try something: run a short command. Leave no file behind that \
was not asked for."
);

/// What a call is answered with when the allowance ran out before it ran.
const NOT_RUN: &str = "Not run: the allowance for this task is used up.";
const STOPPED: &str = "Not run: the person stopped the work before this call.";

/// What the model is told when a message and the work on it were taken out
/// of the conversation because its provider declined to go on.
pub const DECLINED: &str = "[From the harness, not typed by the person: their last message and your work on it were taken out of this conversation, because the model's provider declined to continue with it. Files may have been changed in that work: read a file again before you rely on what you remember of it.]";

/// How long a command of the person's own may run.
pub const OWN_COMMAND_SECONDS: u64 = 120;

/// How long the agent's last check may run when the harness runs it again.
const RECHECK_TIME: std::time::Duration = std::time::Duration::from_secs(60);
/// How many of a failed check's last lines the agent is shown.
const RECHECK_LINES: usize = 40;

/// What the agent is told about a command the person ran themselves: the
/// line, how it ended and what it printed, the middle left out when it is
/// long.
pub fn own_command(command: &str, ran: &crate::tools::ShOutput) -> String {
    const KEPT: usize = 4_000;
    let output = ran.combined();
    let count = output.chars().count();
    let shown = if count > 2 * KEPT {
        let head: String = output.chars().take(KEPT).collect();
        let tail: String = output.chars().skip(count - KEPT).collect();
        format!(
            "{head}\n[... {} characters left out ...]\n{tail}",
            count - 2 * KEPT
        )
    } else {
        output
    };
    let ended = match (ran.timed_out, ran.code) {
        _ if ran.over_memory.is_some() => ran.over_memory_words().unwrap_or_default(),
        (true, _) => format!("stopped after {OWN_COMMAND_SECONDS} seconds"),
        (false, Some(code)) => format!("exit code {code}"),
        (false, None) => "ended by a signal".to_string(),
    };
    format!(
        "[From the harness, not typed as a message: the person ran this command themselves, in the project folder.]\n$ {command}\n[{ended}]\n{}",
        shown.trim_end()
    )
}

/// What the model is told after a reply that was stopped while it was written.
pub const HALTED: &str = "[From the harness, not typed by the person: they stopped your reply to the message above while you were writing it, and none of it was kept. Do not go on with it unless they ask.]";

/// Label of the snapshot taken before the first change in a turn.
pub const SAVE_POINT: &str = "savepoint";
/// Label of the snapshot taken when a session starts.
pub const START_POINT: &str = "start";

/// The gate, as a language server that runs the project's own code meets
/// it: its start is decided the way a command is, as irreversible, and
/// written to `log` when the person was asked or would have been.
pub fn permit_of(policy: &Policy, log: Option<Arc<EventLog>>) -> crate::lsp::Permit {
    let policy = policy.clone();
    crate::lsp::Permit(Arc::new(move |program: &str, ask: bool| {
        let (tool, args) = (
            crate::lsp::gate_name(program),
            crate::lsp::gate_args(program),
        );
        let effect = crate::effects::Effect::Irreversible;
        if !ask {
            return policy.unasked(&tool, &args, effect);
        }
        let decision = policy.decide(&tool, &args, effect);
        if let Some(log) = &log {
            let _ = log.append(Event::GateDecision {
                call_id: String::new(),
                tool,
                effect,
                decision,
            });
        }
        decision.allowed()
    }))
}

pub struct Agent {
    pub model: Arc<dyn Model>,
    pub tools: Registry,
    pub policy: Policy,
    pub log: Arc<EventLog>,
    pub budget: Budget,
    pub ctx: ToolCtx,
    /// When present, a save point is taken before the first change of each turn.
    pub store: Option<Arc<Store>>,
    /// A file the person can write to mid-run to steer the agent.
    pub inbox: Option<PathBuf>,
    pub max_turns: usize,
    /// no turn starts after this moment. a model call or a tool already
    /// running is left to finish, so a run can pass it by one turn.
    pub deadline: Option<Instant>,
    /// set from outside to stop the agent: no turn starts once it is true.
    /// like the deadline, it lets a model call or a tool already running finish.
    pub stop: Option<Arc<AtomicBool>>,
    /// Given the visible reply piece by piece while the model writes it, so
    /// a screen can show it at once. The log still gets the whole reply.
    pub on_text: Option<LiveSink>,
    /// Told when a save point starts and ends: on a big folder one takes a
    /// while, and a screen that showed nothing meanwhile looked stuck.
    pub on_saving: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    /// Set by the agent when the folder had too many files for a save point
    /// and the record says so: said once, not before every change.
    pub saves_off: AtomicBool,
    /// Once a request's prompt has passed this many tokens, the older turns
    /// are put into a summary and the latest stay word for word. Every
    /// request carries the whole conversation, so without this a long
    /// session costs more with each message. None never shortens.
    pub shorten_at: Option<u64>,
    /// How a long conversation is made shorter: a summary, or dropping the
    /// output of older tool calls.
    pub shorten_by: ShortenBy,
    /// Handed the conversation each time it is whole: before every request
    /// to the model, when no call is waiting for its answer. Whoever keeps
    /// the conversation writes it down here, so that a run that is killed
    /// can be carried on from its last finished step.
    pub keep: Option<Keep>,
    /// The size the conversation has to reach before a summary is asked for
    /// again, after one that did not come or one that left it still long.
    /// Kept here and not for one message only: reset with every message, a
    /// summary that never came was asked and paid for again each time the
    /// person spoke.
    pub shorten_wait: AtomicU64,
    /// The person's standing rules, read from their files when the agent was
    /// made. A session starts with them, and a conversation that is carried
    /// on is told when they have changed. None leaves them out altogether.
    pub standing: Option<Standing>,
    /// How large the last request was, kept from one message to the next.
    pub last_size: AtomicU64,
    /// What the agent is to be told ahead of the person's next message,
    /// each as a message of its own: a command they ran themselves since the
    /// last one. Taken when that message is sent.
    pub aside: Mutex<Vec<String>>,
    /// The code map: a short map at the top of the prompt, and beside each
    /// message of the person's a note on the names and files it mentions.
    /// Also on wherever the agent has the `topo` tool.
    pub code_map: bool,
    /// After a reply that changed files, run the agent's last check again
    /// and put how it ended under the change, so that the agent need not
    /// spend a reply on running it. Off unless asked for: whether it saves
    /// more than it costs is not measured yet.
    pub recheck: bool,
    /// The last command the agent ran that checks the work. Kept by the
    /// agent itself, for [`Agent::recheck`].
    pub last_check: Mutex<Option<String>>,
    /// Set for the length of a planning turn, by [`Agent::plan_with`]: the
    /// agent reads and lays out a plan, and no call that changes or runs
    /// anything goes through, whatever is allowed.
    pub planning: AtomicBool,
    /// The model planning turns run on, when it is not [`Agent::model`]: a
    /// larger one to lay out the work and a cheaper one to do it, or the
    /// other way round. None plans on the same model.
    pub plan_model: Option<Arc<dyn Model>>,
    /// The person's own commands at fixed points of the work. None runs none.
    pub hooks: Option<Arc<crate::hooks::Hooks>>,
    /// Where the conversation was shortened while the message now being
    /// answered was worked on: the run of messages each summary stands in
    /// for. A message the provider declines is found again by it.
    pub shortened: Mutex<Vec<(usize, usize)>>,
}

/// How a hook's words reach the model: marked, so it never takes them for the person's.
fn from_hook(text: &str) -> String {
    format!("[From a hook of the person's, not typed by them: {text}]")
}

/// How many times in one turn a Stop hook may send the agent on.
const STOP_HOOK_ROUNDS: usize = 3;

/// What the agent is told in a planning turn, after the person's words.
pub const PLAN_FIRST: &str = "[From the harness, not typed by the person: this is a planning turn. If the message asks for nothing to be changed or run (a question, a greeting, a word to reply with), answer it now, with no plan and no tools. Otherwise find out what you need by reading, lay out the plan with set_plan, and say in a few lines what you will do and what you are unsure of. Change nothing and run no command: such calls are declined in this turn. The person will say when to start.]";

const PLANNING: &str = "Declined: this is a planning turn. Nothing is changed or run until the person says to start. Lay out the plan instead.";

/// Takes the conversation as it stands, to keep it.
pub type Keep = Arc<dyn Fn(&[Message]) + Send + Sync>;

/// The file in a session's folder that holds its conversation.
pub const CONVERSATION: &str = "messages.json";

/// Write a conversation into its session's folder. Written under another
/// name first, so a crash cannot leave half a file.
pub fn save_conversation(session_dir: &Path, messages: &[Message]) -> Result<()> {
    let tmp = session_dir.join("messages.json.tmp");
    fs::write(&tmp, serde_json::to_vec(messages)?)?;
    fs::rename(&tmp, session_dir.join(CONVERSATION))?;
    Ok(())
}

/// A [`Keep`] that writes the conversation into a session's folder. A write
/// that fails here does not end the turn: it is tried again at the next
/// step, and the turn's end writes it once more and reports a failure.
pub fn keep_in(session_dir: &Path) -> Keep {
    let dir = session_dir.to_path_buf();
    Arc::new(move |messages: &[Message]| {
        let _ = save_conversation(&dir, messages);
    })
}

/// Where the pieces of a reply go while it is being written.
pub type LiveSink = Arc<dyn for<'a> Fn(Live<'a>) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The model replied without asking for tools.
    Done,
    MaxTurns,
    Budget(String),
    /// Whoever started the agent told it to stop.
    Stopped,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub text: Option<String>,
    pub turns: usize,
    pub stop: Stop,
    /// Snapshot taken before the agent touched anything, if a store is set.
    pub start_point: Option<String>,
    /// Save points taken before each turn that changed something.
    pub save_points: Vec<String>,
}

/// How an attempt to shorten the conversation went.
enum Shortened {
    Done,
    /// Too few turns yet for a summary to be worth it. Looking again costs nothing.
    Wait,
    /// The provider gave no summary.
    Not,
    /// Done, and writing the summary used up the allowance.
    Over(Exceeded),
}

/// How many of the latest replies stay word for word when the conversation
/// is shortened, each with what its tools returned.
pub const KEEP_REPLIES: usize = 6;

/// How a long conversation is made shorter once its prompt passes
/// [`Agent::shorten_at`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShortenBy {
    /// The model writes a summary of the older turns.
    Summary,
    /// The output of older tool calls is replaced by a line that says what
    /// it was; every message of the person's and every reply of the agent's
    /// stays word for word, and no model is asked. A summary restated the
    /// person's rules in its own words, and in one test run of two the agent
    /// then followed rules that had been replaced. Only when no output is
    /// left to drop and the conversation is still too long are the older
    /// turns summarised: the other end of that road is a prompt the model
    /// refuses for its length.
    #[default]
    Tools,
}

impl std::str::FromStr for ShortenBy {
    type Err = String;

    fn from_str(word: &str) -> Result<Self, String> {
        match word {
            "summary" => Ok(ShortenBy::Summary),
            "tools" => Ok(ShortenBy::Tools),
            other => Err(format!(
                "`{other}` is not a way to shorten: use summary or tools"
            )),
        }
    }
}

/// A tool's output this short stays as it is when a conversation is
/// shortened by its tools: the line put in its place would be no shorter.
const KEPT_OUTPUT: usize = 240;

/// How a tool's output that was dropped begins, so it is not dropped twice.
const DROPPED: &str = "[dropped to keep the conversation short";

/// The tools that only look: calling one again for its output changes nothing.
const LOOKS_ONLY: [&str; 8] = [
    "read_file",
    "list_dir",
    "search",
    "web_fetch",
    "web_search",
    "job_output",
    "consult",
    "skill",
];

/// The most of a call's target kept in the line that stands for its output.
const TARGET_CHARS: usize = 100;

/// What a call acted on, on one line: the command run, the pattern searched
/// for, the address fetched, the file read. None for a call that names
/// nothing of the kind.
fn target_of(args: &serde_json::Value) -> Option<String> {
    const KEYS: [&str; 8] = [
        "command", "pattern", "query", "url", "path", "file", "name", "task",
    ];
    let found = KEYS
        .iter()
        .find_map(|key| args.get(*key).and_then(serde_json::Value::as_str))?;
    // a backtick would end the quoting the line puts it in
    let one_line = found
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('`', "'");
    if one_line.is_empty() {
        return None;
    }
    let short: String = one_line.chars().take(TARGET_CHARS).collect();
    Some(if short.len() < one_line.len() {
        format!("{short}...")
    } else {
        short
    })
}

/// What a summary has to carry.
///
/// The person's rules come first, and in the person's own words. In a
/// session of 155 messages a summary that restated the rules under the
/// heading "latest versions" was followed for the rest of the run, also
/// against two rules the person changed after it: 42 breaks of that kind in
/// one run of two, where the same session sent whole had 1 and 0. So the
/// messages that set or changed a rule are quoted as they were sent, in
/// order, and the summary says that it is overridden by what comes after it.
///
/// What was learned comes next. The first wording said to leave out what
/// files held and what tools returned, and in the first live run the agent
/// then no longer knew what it had read: it read twelve notes again and
/// again until it ran out of turns. Bulk can go, because it can be read
/// again. The facts the open work rests on cannot.
const SUMMARY_INSTRUCTIONS: &str =
    "Summarise this conversation for the agent that will carry it on \
without seeing the turns you summarise. Begin with the person's standing instructions in the \
person's own words: quote, word for word and in the order they were sent, every message in which \
the person set a rule, changed one or withdrew one, each on its own line and numbered. If an \
earlier summary already quotes such messages, carry those quotes over unchanged and add the new \
ones after them. Do not restate the rules in words of your own and do not merge them: a later \
quote overrides an earlier one, and anything the person says after this summary overrides the \
summary. Say so in one line. Then: every request that is still open, what has been done and what \
is left, the decisions made and why, which files were changed, what was checked and what failed. \
Then what was learned from files and from tools that the open work still rests on, as short facts \
with the file each came from, so that nothing has to be read a second time only because this \
summary left it out. Leave out the single jobs that are finished, long file contents and tool \
output that can be read again, and plans that were dropped. Do not call a tool. Answer with the \
summary and nothing else.";

/// Where to cut a conversation so that everything before the cut can be
/// summarised and everything from it on is kept: just before an assistant
/// reply, with `keep` replies from there to the end and something worth
/// summarising before it.
///
/// Cutting before a reply leaves every tool call on the same side as its
/// result. It also makes the first kept message another role than the last
/// summarised one, which the API needs for the reasoning in the kept turns
/// to stay valid.
pub fn cut_point(messages: &[Message], keep: usize) -> Option<usize> {
    let lead = messages
        .iter()
        .take_while(|m| m.role == Role::System)
        .count();
    let replies: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Assistant)
        .map(|(n, _)| n)
        .collect();
    let cut = *replies.get(replies.len().checked_sub(keep.max(1))?)?;
    // a reply that follows another assistant message follows an earlier
    // summary: nothing lies between them to summarise
    let follows_a_reply = messages.get(cut.checked_sub(1)?)?.role == Role::Assistant;
    // and a summary of a turn or two saves nothing
    (!follows_a_reply && cut >= lead + 4).then_some(cut)
}

/// How many tool calls a plan may fall behind before the agent is told.
/// At six, one run of three passed over the first reminder and was thirteen
/// calls behind before it sent its plan again.
pub const PLAN_NUDGE_AFTER: u32 = 5;
/// How the reminder starts, so that one already given can be found again.
const PLAN_NUDGE: &str = "[The plan on the person's screen is behind the work.";

fn step_is_open(step: &serde_json::Value) -> bool {
    step.get("state").and_then(serde_json::Value::as_str) != Some("done")
}

fn steps_of(call: &ToolCall) -> &[serde_json::Value] {
    call.args
        .get("steps")
        .and_then(serde_json::Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A reply that asks for nothing but to show a plan on which every step is
/// done. With words, it is the agent's closing reply.
fn closes_the_plan(calls: &[ToolCall]) -> bool {
    !calls.is_empty()
        && calls.iter().all(|call| call.name == "set_plan")
        && calls.last().is_some_and(|plan| {
            !steps_of(plan).is_empty() && !steps_of(plan).iter().any(step_is_open)
        })
}

/// The tool calls made since the agent last sent its plan, or since it was
/// last told the plan is behind, when that plan still has an open step.
/// Read from the conversation itself, so it holds across messages and after
/// a conversation is picked up again.
fn plan_behind(messages: &[Message]) -> Option<u32> {
    let mut calls = 0u32;
    let mut counting = true;
    for message in messages.iter().rev() {
        if message.role == Role::Tool && message.content.contains(PLAN_NUDGE) {
            counting = false;
        }
        if message.role != Role::Assistant || message.tool_calls.is_empty() {
            continue;
        }
        if let Some(plan) = message
            .tool_calls
            .iter()
            .rev()
            .find(|c| c.name == "set_plan")
        {
            return steps_of(plan).iter().any(step_is_open).then_some(calls);
        }
        if counting {
            calls += message.tool_calls.len() as u32;
        }
    }
    None
}

/// Whether a tool's answer has a picture riding beside its words.
fn holds_picture(message: &Message) -> bool {
    matches!(message.role, Role::Tool | Role::User)
        && matches!(&message.raw, Some(serde_json::Value::Array(blocks))
            if blocks.iter().any(|block| block["type"] == "image"))
}

/// Whether the model's API refused a request because the conversation is
/// longer than the model takes. Anthropic answers 400 with "prompt is too
/// long" on every model (its page on context windows). The other two are the
/// code and the sentence OpenAI-style endpoints are known for; a refusal in
/// other words is an error as before. Anthropic also takes a request whose
/// reply then has no room left, and stops the reply: one cut off so before
/// it was usable is the same thing. With shortening at 100,000 tokens no
/// session came near that; at 500,000 one on a model that holds 200,000 does.
fn too_long(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("prompt is too long")
        || text.contains("context_length_exceeded")
        || text.contains("maximum context length")
        || text.contains(crate::model::MEMORY_FULL)
}

/// What the model's API said, when it refused a request over a picture.
/// A refusal has no code that names the cause for every case (too large, not
/// readable, too many), so this goes by the status and the word.
fn picture_refusal(error: &anyhow::Error) -> Option<String> {
    let text = format!("{error:#}");
    if !text.contains("HTTP 400") || !text.to_ascii_lowercase().contains("image") {
        return None;
    }
    // the API's own sentence, when the error carries its JSON
    let said = text
        .find('{')
        .and_then(|at| serde_json::from_str::<serde_json::Value>(&text[at..]).ok())
        .and_then(|body| {
            body.pointer("/error/message")
                .and_then(|message| message.as_str())
                .map(str::to_string)
        })
        .unwrap_or(text);
    Some(said.chars().take(300).collect())
}

/// One writer or reader of a note file at a time. A writer that had opened
/// the file just before a reader moved it aside wrote its line into a file
/// that was then deleted: one line of forty typed in a burst, on a Mac.
static NOTES: Mutex<()> = Mutex::new(());

/// Add a line to a note file, for the agent to read at its next step. Every
/// writer in this program goes through here. A program outside that appends
/// to the file on its own is not held back by the lock.
pub fn leave_note(path: &Path, text: &str) -> Result<()> {
    let _one = NOTES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    // one write, so a reader never sees half a line
    file.write_all(format!("{}\n", text.trim_end_matches(['\r', '\n'])).as_bytes())?;
    Ok(())
}

/// Read and clear a note file. The file is moved aside before it is read, so
/// a line written while this runs lands in a fresh file and is read next time
/// instead of being wiped.
pub fn take_note(path: &Path) -> Result<Option<String>> {
    let _one = NOTES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match fs::metadata(path) {
        Ok(meta) if meta.len() > 0 => {}
        _ => return Ok(None),
    }
    let taken = path.with_extension("taken");
    // on Windows another program, such as a virus scanner looking at the file
    // that was just written, can hold it for a moment, and the move or the read
    // fails. that is not an error: the note stays where it is and is read on
    // the next look. failing here ended a turn and left the chat waiting.
    if fs::rename(path, &taken).is_err() {
        return Ok(None);
    }
    let Ok(text) = fs::read_to_string(&taken) else {
        let _ = fs::rename(&taken, path);
        return Ok(None);
    };
    let _ = fs::remove_file(&taken);
    // put an empty file back unless a writer already made a new one
    let _ = OpenOptions::new().create(true).append(true).open(path);
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_string()))
}

struct TurnSave<'a> {
    points: &'a mut Vec<String>,
    done: bool,
}

/// A call that passed the hooks and the gate, as it is to run.
struct Admitted {
    /// with its input as a hook of the person's changed it
    call: ToolCall,
    tool: Arc<dyn crate::tools::Tool>,
    before: crate::hooks::Before,
}

/// What became of a call at the gate: its answer, where it is not to run or
/// the allowance ran out before it, or the call to run.
enum Admission {
    Answered(std::result::Result<ToolOutput, Exceeded>),
    Run(Box<Admitted>),
}

/// The first message of a conversation that is carried on, written anew:
/// the harness's own brief, then the rules the conversation carried. A
/// session's folder can arrive with a project, and what it holds as its
/// first message was taken for the harness's own words. The rules stay as
/// they were carried: where they are not the ones on disk, the next message
/// says so and replaces them, as for any rules that changed. `notes` is what
/// [`crate::memory::opening`] gives now: the notes are read anew, not taken
/// from the folder. Written the same when nothing was tampered with and no
/// note was added, so a prompt still held by the provider is not lost.
pub fn own_brief(messages: &mut Vec<Message>, notes: &str) {
    let carried = messages
        .first()
        .filter(|first| first.role == Role::System)
        .map(|first| crate::standing::opening_of(&first.content))
        .unwrap_or_default();
    let brief = format!("{SYSTEM_PROMPT}{notes}{carried}");
    match messages.first_mut() {
        Some(first) if first.role == Role::System => first.content = brief,
        _ => messages.insert(0, Message::system(brief)),
    }
}

impl Agent {
    /// A save point of the folder, written in the record. None when the
    /// folder has too many files for one: that is said in the record once,
    /// and the work goes on without.
    fn save_point(&self, store: &Store, label: &str) -> Result<Option<String>> {
        match self.saving(|| store.snapshot(&self.ctx.workspace)) {
            Ok(id) => {
                self.log.append(Event::Snapshot {
                    id: id.clone(),
                    label: label.to_string(),
                })?;
                Ok(Some(id))
            }
            Err(error) => match error.downcast_ref::<TooManyFiles>() {
                Some(too_many) => {
                    if !self.saves_off.swap(true, Ordering::SeqCst) {
                        self.log.append(Event::SavePointsOff {
                            files: too_many.found,
                        })?;
                    }
                    Ok(None)
                }
                None => Err(error),
            },
        }
    }

    /// A save point, with whoever watches told that it began and ended, the
    /// end said even when it failed.
    fn saving<T>(&self, take: impl FnOnce() -> Result<T>) -> Result<T> {
        if let Some(tell) = &self.on_saving {
            tell(true);
        }
        let taken = take();
        if let Some(tell) = &self.on_saving {
            tell(false);
        }
        taken
    }

    /// An agent with what it cannot do without, and nothing else: no
    /// allowance, store, inbox, hooks or rules, and fifty turns. Set what a
    /// caller needs with `Agent { inbox: Some(..), ..Agent::new(..) }`.
    pub fn new(
        model: Arc<dyn Model>,
        tools: Registry,
        policy: Policy,
        log: Arc<EventLog>,
        mut ctx: ToolCtx,
    ) -> Agent {
        // a language server that runs the project's code passes this
        // agent's gate before it starts. a helper sent by another agent
        // keeps the gate of the one that sent it.
        // a helper this agent sends is held to this agent's gate for what
        // it may not do unasked. a helper sent by a helper keeps the first
        if ctx.gate.is_none() {
            let asked = policy.clone();
            ctx.gate = Some(crate::tools::SenderGate(Arc::new(
                move |tool: &str, args: &serde_json::Value, effect: Effect| {
                    asked.decide(tool, args, effect).allowed()
                },
            )));
        }
        if ctx.permit.is_none() {
            ctx.permit = Some(permit_of(&policy, Some(log.clone())));
        }
        Agent {
            model,
            tools,
            policy,
            log,
            budget: Budget::unlimited(),
            ctx,
            store: None,
            inbox: None,
            max_turns: 50,
            deadline: None,
            stop: None,
            on_text: None,
            on_saving: None,
            saves_off: AtomicBool::new(false),
            shorten_at: None,
            shorten_by: ShortenBy::default(),
            keep: None,
            shorten_wait: Default::default(),
            standing: None,
            last_size: Default::default(),
            aside: Default::default(),
            code_map: false,
            recheck: false,
            last_check: Default::default(),
            planning: Default::default(),
            plan_model: None,
            hooks: None,
            shortened: Default::default(),
        }
    }

    pub fn run(&self, task: &str) -> Result<Outcome> {
        self.start(&mut Vec::new(), task)
    }

    /// Run a task and leave the whole exchange in `messages`, so that
    /// [`Agent::follow_up`] can carry the conversation on.
    pub fn start(&self, messages: &mut Vec<Message>, task: &str) -> Result<Outcome> {
        self.start_with(messages, task, Vec::new())
    }

    /// When the model's provider declined the request, take the message it
    /// declined back out, with all that followed it: the conversation is as
    /// it was before the person sent it. Left in, it was sent again with
    /// every later message.
    fn forget_declined(
        &self,
        messages: &mut Vec<Message>,
        before: usize,
        outcome: Result<Outcome>,
    ) -> Result<Outcome> {
        let declined = outcome.as_ref().is_err_and(|error| {
            error
                .chain()
                .any(|cause| cause.is::<crate::model::Refused>())
        });
        // a summary that took the place of older messages on the way moved
        // the message back. counted from where it stood before, the cut
        // missed it, and it was declined again with every later message.
        let mut at = Some(before);
        for (lead, cut) in std::mem::take(&mut *self.shortened.lock().expect("shortened lock")) {
            at = at.and_then(|at| match at {
                at if cut <= at => Some(at - (cut - lead - 1)),
                at if at <= lead => Some(at),
                // the summary took it in: there is no cutting it out
                _ => None,
            });
        }
        let Some(before) = at else {
            return outcome;
        };
        if declined && messages.len() > before {
            // files may have been changed on the way, and the record of that goes too
            let worked = messages[before..].iter().any(|m| m.role == Role::Tool);
            messages.truncate(before);
            if worked && before > 0 {
                messages.push(Message::user(DECLINED));
            }
            if let Some(keep) = &self.keep {
                keep(messages);
            }
        }
        outcome
    }

    fn tell_aside(&self, messages: &mut Vec<Message>) {
        let told = std::mem::take(&mut *self.aside.lock().expect("aside lock poisoned"));
        messages.extend(told.into_iter().map(Message::user));
    }

    /// What a file write does here, which the tool cannot tell from its
    /// arguments. A write is allowed unasked because a save point undoes it.
    /// One that no save point holds is not undone by anything, and one that
    /// changes what save points hold, or what the next session reads as the
    /// person's rules, is more than a change to a file: each is asked about
    /// as a command is.
    fn effect_here(&self, effect: Effect, call: &ToolCall) -> Effect {
        let path = call.args.get("path").and_then(serde_json::Value::as_str);
        let (Effect::Write, Some(given)) = (effect, path) else {
            return effect;
        };
        // judged by the file the write lands on, as the tool finds it: on
        // Windows `.ENV` is the ignored `.env`, and `src/../.env` and an
        // absolute path are the same file too. spelled as given, each passed
        // as a file a save point holds, and was written unasked.
        let Ok(full) = crate::tools::resolve_path(&self.ctx, given) else {
            // the tool refuses it, with nothing to ask about
            return effect;
        };
        let real = crate::tools::resolved(&full);
        let workspace = crate::tools::resolved(&self.ctx.workspace);
        // the person's own settings, when the workspace holds their home
        // folder: a write there can make another program run code, and no
        // undo of this project's reaches it
        if crate::tools::persons_own(&real, &workspace) {
            return Effect::Irreversible;
        }
        let Some(store) = &self.store else {
            return effect;
        };
        let path = match real.strip_prefix(&workspace) {
            Ok(inside) => inside.to_string_lossy().replace('\\', "/"),
            Err(_) => return effect,
        };
        let path = path.as_str();
        let name = crate::tools::folded(std::ffi::OsStr::new(
            path.rsplit('/').next().unwrap_or(path),
        ));
        let ignore_file = name == ".gitignore" || name == ".ignore";
        if ignore_file
            || !store.holds(&self.ctx.workspace, path)
            || crate::standing::is_rules_file(&self.ctx.workspace, path)
        {
            Effect::Irreversible
        } else {
            effect
        }
    }

    /// A planning turn: the person's message is answered with a plan, and
    /// nothing is changed or run on the way to it. It starts the conversation
    /// or carries it on, whichever `messages` calls for. The message after
    /// it, sent the ordinary way, is the person's go-ahead or their change
    /// to the plan.
    pub fn plan_with(
        &self,
        messages: &mut Vec<Message>,
        text: &str,
        pictures: Vec<Image>,
    ) -> Result<Outcome> {
        self.planning.store(true, Ordering::SeqCst);
        let outcome = if messages.is_empty() {
            self.start_with(messages, text, pictures)
        } else {
            self.follow_up_with(messages, text, pictures)
        };
        self.planning.store(false, Ordering::SeqCst);
        outcome
    }

    /// [`Agent::start`], with pictures the person sent along: a screenshot
    /// pasted beside the words.
    pub fn start_with(
        &self,
        messages: &mut Vec<Message>,
        task: &str,
        pictures: Vec<Image>,
    ) -> Result<Outcome> {
        // the person's hooks first: one may stop the message before anything is changed
        let added = self.hooked_prompt(task)?;
        let started = self
            .hooks
            .as_ref()
            .map(|hooks| hooks.session_start())
            .unwrap_or_default();
        let start_point = match &self.store {
            Some(store) => {
                // save points past their time go first, at most once a day. a
                // store that cannot be tidied still takes save points.
                let _ = store.tidy(&self.ctx.workspace);
                self.save_point(store, START_POINT)?
            }
            None => None,
        };
        self.log.append(Event::SessionStart {
            task: task.to_string(),
            snapshot: start_point.clone(),
            pictures: pictures.len(),
        })?;
        messages.clear();
        let mut brief = SYSTEM_PROMPT.to_string();
        // what was noted in earlier sessions of this project, ahead of the
        // rules: a conversation's rules are whatever follows their marker
        brief.push_str(&crate::memory::opening(
            self.ctx.home.as_deref(),
            &self.ctx.workspace,
        ));
        // the code map: made now, kept all session. before the rules,
        // which have to come last.
        if self.maps() {
            brief.push_str(&crate::topo::prompt_map(&self.ctx));
        }
        if let Some(standing) = self.standing.as_ref().filter(|s| !s.text.is_empty()) {
            brief.push_str(&standing.opening());
            self.log.append(Event::Rules {
                from: standing.from.clone(),
                chars: standing.text.chars().count(),
                changed: false,
            })?;
        }
        messages.push(Message::system(brief));
        self.tell_aside(messages);
        for text in started {
            messages.push(Message::user(from_hook(&text)));
        }
        messages.push(Message::user_with(task, pictures));
        self.note_on(messages, task);
        for text in added {
            messages.push(Message::user(from_hook(&text)));
        }
        if self.planning.load(Ordering::SeqCst) {
            messages.push(Message::user(PLAN_FIRST));
        }
        let outcome = self.work(messages, start_point);
        // nothing was in the conversation before this message
        self.forget_declined(messages, 0, outcome)
    }

    /// Carry a conversation on with another message from the person.
    /// `messages` is what [`Agent::start`] or an earlier follow-up left.
    pub fn follow_up(&self, messages: &mut Vec<Message>, text: &str) -> Result<Outcome> {
        self.follow_up_with(messages, text, Vec::new())
    }

    /// [`Agent::follow_up`], with pictures the person sent along.
    pub fn follow_up_with(
        &self,
        messages: &mut Vec<Message>,
        text: &str,
        pictures: Vec<Image>,
    ) -> Result<Outcome> {
        // the person's hooks first: one may stop the message before it is sent
        let added = self.hooked_prompt(text)?;
        // where the conversation stood before this message, should it be declined
        let before = messages.len();
        // the rules on disk are not what this conversation carries: the
        // person edited their file. the new wording goes in as a message of
        // its own, before theirs. what was already said is left as it is.
        if let Some(update) = self.standing.as_ref().and_then(|s| s.update(messages)) {
            let standing = self.standing.as_ref().expect("checked above");
            self.log.append(Event::Rules {
                from: standing.from.clone(),
                chars: standing.text.chars().count(),
                changed: true,
            })?;
            messages.push(update);
        }
        self.log.append(Event::UserMessage {
            text: text.to_string(),
            pictures: pictures.len(),
        })?;
        self.tell_aside(messages);
        messages.push(Message::user_with(text, pictures));
        self.note_on(messages, text);
        for text in added {
            messages.push(Message::user(from_hook(&text)));
        }
        if self.planning.load(Ordering::SeqCst) {
            messages.push(Message::user(PLAN_FIRST));
        }
        let outcome = self.work(messages, None);
        self.forget_declined(messages, before, outcome)
    }

    /// Whether this agent works with the code map.
    fn maps(&self) -> bool {
        self.code_map || self.tools.get("topo").is_some()
    }

    /// Beside a message of the person's, what the code map holds on the
    /// names and files it mentions: where each is defined and which files
    /// use it. A message of its own after theirs, so their words stay as
    /// they wrote them, and nothing earlier in the conversation changes: the
    /// provider's cache of it holds. The whole map at the top was all the
    /// agent had before, and in sixty test runs it never once asked the map's
    /// tools where a thing was.
    fn note_on(&self, messages: &mut Vec<Message>, text: &str) {
        if !self.maps() {
            return;
        }
        if let Some(note) = crate::topo::note_for(&self.ctx, text, crate::topo::PROMPT_WAIT) {
            messages.push(Message::user(note));
        }
    }

    /// The Stop hooks, as the agent is about to end its turn: a reason to go
    /// on, a few times a turn at most, so two hooks cannot keep it going for good.
    fn stop_hook(&self, rounds: &mut usize) -> Option<String> {
        if *rounds >= STOP_HOOK_ROUNDS {
            return None;
        }
        let reason = self.hooks.as_ref()?.stop(*rounds > 0)?;
        *rounds += 1;
        Some(reason)
    }

    /// The UserPromptSubmit hooks on a message: what they add, or an error
    /// with their reason when one stops it. Nothing is sent then.
    fn hooked_prompt(&self, text: &str) -> Result<Vec<String>> {
        let Some(hooks) = &self.hooks else {
            return Ok(Vec::new());
        };
        hooks.prompt(text).map_err(|reason| {
            anyhow!(
                "a hook of yours stopped this message, and it was not sent{}",
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(": {reason}")
                }
            )
        })
    }

    /// One turn of work, closed in the log however it ends. A turn that
    /// broke off with an error left no end there, and a screen that follows
    /// the log went on showing the work as under way, its clock running.
    fn work(&self, messages: &mut Vec<Message>, start_point: Option<String>) -> Result<Outcome> {
        self.shortened.lock().expect("shortened lock").clear();
        let outcome = self.work_through(messages, start_point);
        if let Err(error) = &outcome {
            let _ = self.log.append(Event::SessionEnd {
                reason: format!("error: {error:#}"),
            });
        }
        outcome
    }

    /// The loop: ask the model, run what it asks for, until it answers
    /// without asking for tools.
    fn work_through(
        &self,
        messages: &mut Vec<Message>,
        start_point: Option<String>,
    ) -> Result<Outcome> {
        let specs: Vec<ToolSpec> = self
            .tools
            .iter()
            .map(|tool| ToolSpec {
                name: tool.name().to_string(),
                description: tool.description().to_string(),
                schema: tool.schema(),
            })
            .collect();
        let mut save_points = Vec::new();
        let mut last_text = None;
        let mut turns = 0usize;
        // a press of Stop is seen while a reply comes in, not only between steps
        if let Some(stop) = &self.stop {
            self.model.watch(stop.clone());
            if let Some(planner) = &self.plan_model {
                planner.watch(stop.clone());
            }
        }
        // how large the next request will be, going by the last one: the one
        // before this message too. counted from nothing with every message,
        // a conversation of single replies was never shortened, and grew
        // until the model refused it for its length. a conversation carried
        // on by a new program has no last request, so its text is weighed.
        let weighed = messages
            .iter()
            .map(|message| message.content.len() as u64)
            .sum::<u64>()
            / 4;
        let mut size = self.last_size.load(Ordering::Relaxed).max(weighed);
        let mut shorten_at = self
            .shorten_at
            .map(|at| at.max(self.shorten_wait.load(Ordering::Relaxed)));
        let mut just_shortened = false;
        let mut stop_rounds = 0usize;

        let stop = loop {
            if turns >= self.max_turns {
                break Stop::MaxTurns;
            }
            if self
                .stop
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
            {
                break Stop::Stopped;
            }
            // an allowance that is used up stays used up: every further
            // message sent one more whole request before it was told so
            if let Err(exceeded) = self.budget.charge_tokens(0) {
                break self.over_budget(exceeded)?;
            }
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                // without this a climb's time limit only held between attempts:
                // one attempt of a slow model ran 33 minutes past a 10-minute limit
                let reason = "the time limit was reached".to_string();
                self.log.append(Event::BudgetExceeded {
                    reason: reason.clone(),
                })?;
                break Stop::Budget(reason);
            }
            turns += 1;

            if let Some(text) = self.take_inbox()? {
                self.log.append(Event::UserMessage {
                    text: text.clone(),
                    pictures: 0,
                })?;
                messages.push(Message::user(text));
            }
            // a background job that ended since the last step. only the agent
            // that can run them hears it: a helper agent has no shell
            if self.tools.get("job_output").is_some() {
                if let Some(news) = crate::jobs::news(&self.ctx.workspace) {
                    messages.push(Message::user(news));
                }
            }

            if shorten_at.is_some_and(|at| size >= at) {
                let shortened = match self.shorten_by {
                    ShortenBy::Summary => self.shorten(messages, &specs)?,
                    ShortenBy::Tools => match self.drop_old_outputs(messages)? {
                        // no output left to drop, and still too long: only
                        // a summary of the older turns makes it shorter now
                        Shortened::Not => self.shorten(messages, &specs)?,
                        dropped => dropped,
                    },
                };
                match shortened {
                    Shortened::Done => {
                        just_shortened = true;
                        // what the next look goes by, should the request
                        // that follows fail: left at the size from before,
                        // the next message found nothing more to drop and
                        // paid for a summary of a conversation already short
                        let weighed = messages
                            .iter()
                            .map(|message| message.content.len() as u64)
                            .sum::<u64>()
                            / 4;
                        self.last_size.store(weighed, Ordering::Relaxed);
                    }
                    Shortened::Wait => {}
                    // no summary came of it. asking again at every turn would
                    // pay for the attempt each time, so wait for a fifth more.
                    Shortened::Not => {
                        let wait = size + size / 5;
                        self.shorten_wait.store(wait, Ordering::Relaxed);
                        shorten_at = Some(wait);
                    }
                    Shortened::Over(exceeded) => break self.over_budget(exceeded)?,
                }
            }

            if let Some(keep) = &self.keep {
                keep(messages);
            }

            let completion = match self.ask(messages, &specs) {
                Ok(completion) => completion,
                // the person stopped the reply while it was being written.
                // what had come in is not kept, and the model is told: left
                // unsaid, it would answer that message again with the next.
                Err(error) if error.is::<crate::model::Halted>() => {
                    messages.push(Message::user(HALTED));
                    break Stop::Stopped;
                }
                // the conversation has outgrown what the model takes. it is
                // refused again with every later request, so the session
                // could not go on at all: the wait after the last shortening
                // can end past the model's limit, and a limit is not known
                // here for every model. so it is shortened now, whatever the
                // wait says, and the request is sent once more. where the
                // person said never to shorten, the refusal stands as it is.
                Err(error) if self.shorten_at.is_some() && too_long(&error) => {
                    match self.ask_shorter(messages, &specs, error)? {
                        Ok(completion) => {
                            just_shortened = true;
                            completion
                        }
                        Err(exceeded) => break self.over_budget(exceeded)?,
                    }
                }
                Err(error) => {
                    // a picture the model's API cannot take is refused again
                    // with every later request, and the conversation is lost
                    // with it. so the pictures that came in since the last
                    // reply are taken back out, the model is told why, and
                    // the request is sent once more.
                    let Some(reason) = picture_refusal(&error) else {
                        return Err(error);
                    };
                    if !self.take_back_pictures(messages, &reason)? {
                        return Err(error);
                    }
                    self.ask(messages, &specs)?
                }
            };
            self.log.append(Event::ModelResponse {
                text: completion.text.clone(),
                tool_calls: completion.tool_calls.clone(),
                usage: completion.usage,
                model: completion.model.clone(),
            })?;
            if completion.text.is_some() {
                last_text = completion.text.clone();
            }
            // the next request carries this prompt and this reply
            size = completion.usage.total();
            self.last_size.store(size, Ordering::Relaxed);
            if std::mem::take(&mut just_shortened) {
                // what is left after a summary can still be over the limit,
                // when the turns kept are large. summarising again at once
                // would pay for a summary of almost nothing, every turn: in
                // the first live run that happened 22 times in 50 turns. so
                // the next one waits until there is half as much again.
                let wait = size + size / 2;
                self.shorten_wait.store(wait, Ordering::Relaxed);
                shorten_at = self.shorten_at.map(|at| at.max(wait));
            }
            if let Err(exceeded) = self.budget.charge_tokens(completion.usage.total()) {
                // the reply that used up the allowance was paid for and is
                // shown to the person, so it stays in the conversation: when
                // that is carried on, the model has to know what it said.
                // its calls are not run, and each gets that as its answer.
                if completion.text.is_some() || !completion.tool_calls.is_empty() {
                    messages.push(Message::reply(&completion));
                }
                for call in &completion.tool_calls {
                    let stopped = self.not_run(call)?;
                    messages.push(Message::tool(call.id.clone(), stopped.content));
                }
                break self.over_budget(exceeded)?;
            }
            if completion.tool_calls.is_empty() {
                if completion.text.is_some() {
                    messages.push(Message::reply(&completion));
                }
                // A note that arrived while the model was writing its closing
                // reply would otherwise be lost: the run would end unread.
                if let Some(text) = self.take_inbox()? {
                    self.log.append(Event::UserMessage {
                        text: text.clone(),
                        pictures: 0,
                    })?;
                    messages.push(Message::user(text));
                    continue;
                }
                if let Some(reason) = self.stop_hook(&mut stop_rounds) {
                    messages.push(Message::user(from_hook(&reason)));
                    continue;
                }
                break Stop::Done;
            }

            // closing words that carry the final plan and ask for nothing
            // else are the end of the turn: answering the plan with another
            // request would buy a second closing reply and nothing more.
            // measured, that turn cost about a third of a session of small jobs.
            let closing = completion.text.is_some() && closes_the_plan(&completion.tool_calls);
            messages.push(Message::reply(&completion));
            let (mut outputs, exceeded) = match self
                .execute(&completion.tool_calls, &mut save_points)
            {
                Ok(done) => done,
                Err(error) => {
                    // the harness itself failed: a save point that could
                    // not be taken, a log that could not be written. the
                    // calls get an answer all the same. a call left
                    // without one makes every later request fail, and
                    // what is saved of the conversation could never be
                    // carried on.
                    for call in &completion.tool_calls {
                        messages.push(Message::tool(
                                call.id.clone(),
                                format!(
                                    "The harness failed while this turn's calls were running, so it is not known whether this one ran: {error:#}"
                                ),
                            ));
                    }
                    return Err(error);
                }
            };
            if self.recheck {
                self.recheck_after(&completion.tool_calls, &mut outputs)?;
            }
            // a plan the agent last sent some steps ago is behind the work,
            // and the person is looking at it. say so where the agent reads.
            let behind = plan_behind(messages).filter(|steps| *steps >= PLAN_NUDGE_AFTER);
            if let (Some(steps), Some(last)) = (behind, outputs.last_mut()) {
                last.content.push_str(&format!(
                    "\n\n{PLAN_NUDGE} It was last updated {steps} steps ago. Send set_plan together with your next calls, unless nothing on it has changed.]"
                ));
            }
            for (call, output) in completion.tool_calls.iter().zip(outputs) {
                let said = Message::tool(call.id.clone(), output.content);
                messages.push(match output.image {
                    // the picture rides beside the tool's words, in the form
                    // a model takes it. only an adapter that can send
                    // pictures looks at this.
                    Some(image) => Message {
                        raw: Some(serde_json::json!([
                            {"type": "image", "source": {
                                "type": "base64",
                                "media_type": image.media_type,
                                "data": image.data,
                            }},
                        ])),
                        ..said
                    },
                    None => said,
                });
            }
            if let Some(exceeded) = exceeded {
                break self.over_budget(exceeded)?;
            }
            if closing {
                if let Some(text) = self.take_inbox()? {
                    self.log.append(Event::UserMessage {
                        text: text.clone(),
                        pictures: 0,
                    })?;
                    messages.push(Message::user(text));
                    continue;
                }
                if let Some(reason) = self.stop_hook(&mut stop_rounds) {
                    messages.push(Message::user(from_hook(&reason)));
                    continue;
                }
                break Stop::Done;
            }
        };

        self.log.append(Event::SessionEnd {
            reason: match &stop {
                // a plan was laid out and none of it done: the panel that
                // reads the log must not take its steps for finished
                Stop::Done if self.planning.load(Ordering::SeqCst) => "planned".to_string(),
                Stop::Done => "done".to_string(),
                Stop::MaxTurns => "max_turns".to_string(),
                Stop::Budget(reason) => format!("budget: {reason}"),
                Stop::Stopped => "stopped".to_string(),
            },
        })?;
        Ok(Outcome {
            text: last_text,
            turns,
            stop,
            start_point,
            save_points,
        })
    }

    /// Put a summary in place of the older turns.
    /// Shorten by tools: the output of every tool call before the latest
    /// replies is put aside, a line in its place says what it was. Nothing is
    /// asked of the model, and no message is taken out: the person's
    /// messages and the agent's replies, its reasoning signed by its provider
    /// among them, stay as they were.
    fn drop_old_outputs(&self, messages: &mut [Message]) -> Result<Shortened> {
        let Some(cut) = cut_point(messages, KEEP_REPLIES) else {
            return Ok(Shortened::Wait);
        };
        // which tool each call was and what it acted on, by its id
        let named: std::collections::HashMap<String, (String, Option<String>)> = messages[..cut]
            .iter()
            .flat_map(|message| message.tool_calls.iter())
            .map(|call| (call.id.clone(), (call.name.clone(), target_of(&call.args))))
            .collect();
        let (mut outputs, mut chars) = (0usize, 0usize);
        for message in messages[..cut].iter_mut() {
            let long = message.content.chars().count() > KEPT_OUTPUT;
            // a picture a tool gave back rides beside its words, and went
            // with every request from then on: a session of screenshots
            // grew by each one, and no picture was ever put aside
            let pictured = message.role == Role::Tool && holds_picture(message);
            if message.role != Role::Tool
                || !(long || pictured)
                || message.content.starts_with(DROPPED)
            {
                continue;
            }
            let call = message.tool_call_id.as_ref().and_then(|id| named.get(id));
            let tool = call.map_or("a tool", |(name, _)| name.as_str());
            // the file, pattern or command, so the line says what is gone:
            // told only that something was read, the model read it again
            let of = match call.and_then(|(_, target)| target.as_ref()) {
                Some(target) => format!(" for `{target}`"),
                None => String::new(),
            };
            let lines = message.content.lines().count();
            // only a call that looks is safe to make again for its output.
            // told to run a command again to see what it printed, a model
            // pushed twice
            let again = if LOOKS_ONLY.contains(&tool) || tool.starts_with("topo") {
                "Run it again if you need it."
            } else {
                "What it did still stands: do not run it again only to see this."
            };
            if pictured {
                chars += message.raw.take().map_or(0, |raw| raw.to_string().len());
            }
            if !long {
                // its words are short and stay: only the picture goes
                message.content.push_str(&format!(
                    "\n\n[its picture is dropped to keep the conversation short. {again}]"
                ));
                outputs += 1;
                continue;
            }
            let line = format!(
                "{DROPPED}: what {tool} gave back{of}, {lines} line{}{}. {again}]",
                if lines == 1 { "" } else { "s" },
                if pictured { " and a picture" } else { "" }
            );
            chars += message.content.len().saturating_sub(line.len());
            message.content = line;
            outputs += 1;
        }
        if outputs == 0 {
            return Ok(Shortened::Not);
        }
        self.log.append(Event::Pruned { outputs, chars })?;
        Ok(Shortened::Done)
    }

    fn shorten(&self, messages: &mut Vec<Message>, specs: &[ToolSpec]) -> Result<Shortened> {
        let Some(cut) = cut_point(messages, KEEP_REPLIES) else {
            return Ok(Shortened::Wait);
        };
        let done = match self
            .model
            .compact(&messages[..cut], specs, SUMMARY_INSTRUCTIONS)
        {
            Ok(Some(done)) => done,
            Ok(None) => return Ok(Shortened::Not),
            Err(error) => {
                // the conversation is still whole and still right
                eprintln!(
                    "ibexx: the conversation could not be shortened and goes on whole: {error:#}"
                );
                return Ok(Shortened::Not);
            }
        };
        let lead = messages
            .iter()
            .take_while(|m| m.role == Role::System)
            .count();
        let Some(summary) = done.message else {
            // asked and paid for, and no summary came. the request is logged
            // and charged like any other: left out, the session's cost read
            // too low and an allowance could be passed without a word.
            self.log.append(Event::Compacted {
                summarized: 0,
                kept: messages.len() - lead,
                usage: done.usage,
            })?;
            return match self.budget.charge_tokens(done.usage.total()) {
                Ok(()) => Ok(Shortened::Not),
                Err(exceeded) => Ok(Shortened::Over(exceeded)),
            };
        };
        self.log.append(Event::Compacted {
            summarized: cut - lead,
            kept: messages.len() - cut,
            usage: done.usage,
        })?;
        messages.splice(lead..cut, [summary]);
        self.shortened
            .lock()
            .expect("shortened lock")
            .push((lead, cut));
        match self.budget.charge_tokens(done.usage.total()) {
            Ok(()) => Ok(Shortened::Done),
            Err(exceeded) => Ok(Shortened::Over(exceeded)),
        }
    }

    /// Make a conversation the model's API refused as too long shorter, and
    /// ask again: first by dropping the output of older tool calls, where
    /// that is how this agent shortens, then by a summary of the older turns.
    /// The refusal itself comes back when nothing made it short enough. The
    /// inner error is an allowance that the summary used up.
    fn ask_shorter(
        &self,
        messages: &mut Vec<Message>,
        specs: &[ToolSpec],
        refused: anyhow::Error,
    ) -> Result<std::result::Result<Completion, Exceeded>> {
        let mut refused = refused;
        for by in [ShortenBy::Tools, ShortenBy::Summary] {
            if by == ShortenBy::Tools && self.shorten_by == ShortenBy::Summary {
                continue;
            }
            let shortened = match by {
                ShortenBy::Tools => self.drop_old_outputs(messages)?,
                ShortenBy::Summary => self.shorten(messages, specs)?,
            };
            match shortened {
                Shortened::Done => {}
                Shortened::Over(exceeded) => return Ok(Err(exceeded)),
                // nothing to drop, or too few turns for a summary
                Shortened::Wait | Shortened::Not => continue,
            }
            if let Some(keep) = &self.keep {
                keep(messages);
            }
            match self.ask(messages, specs) {
                Ok(completion) => return Ok(Ok(completion)),
                Err(error) if too_long(&error) => refused = error,
                Err(error) => return Err(error),
            }
        }
        Err(refused)
    }

    fn ask(&self, messages: &[Message], specs: &[ToolSpec]) -> Result<Completion> {
        let model = match &self.plan_model {
            Some(planner) if self.planning.load(Ordering::SeqCst) => planner,
            _ => &self.model,
        };
        match &self.on_text {
            Some(sink) => model.complete_live(messages, specs, &|piece| sink(piece)),
            None => model.complete(messages, specs),
        }
    }

    /// Take out the pictures that tools handed over since the model's last
    /// reply, and say so in each tool's words. Whether there was one.
    fn take_back_pictures(&self, messages: &mut [Message], reason: &str) -> Result<bool> {
        let from = messages
            .iter()
            .rposition(|m| m.role == Role::Assistant)
            .map_or(0, |at| at + 1);
        let mut any = false;
        for message in &mut messages[from..] {
            if !holds_picture(message) {
                continue;
            }
            message.raw = None;
            message.content.push_str(&format!(
                "\n\n[The picture could not be shown after all. The model's API refused it: {reason}]"
            ));
            self.log.append(Event::PictureRefused {
                call_id: message.tool_call_id.clone().unwrap_or_default(),
                reason: reason.to_string(),
            })?;
            any = true;
        }
        Ok(any)
    }

    fn over_budget(&self, exceeded: Exceeded) -> Result<Stop> {
        let reason = exceeded.to_string();
        self.log.append(Event::BudgetExceeded {
            reason: reason.clone(),
        })?;
        Ok(Stop::Budget(reason))
    }

    /// Read and clear the inbox, if someone wrote to it.
    pub fn take_inbox(&self) -> Result<Option<String>> {
        let Some(path) = &self.inbox else {
            return Ok(None);
        };
        take_note(path)
    }

    /// A call that can run without asking and without ordering constraints.
    fn parallel_safe(&self, call: &ToolCall) -> bool {
        match self.tools.get(&call.name) {
            Some(tool) => {
                tool.effect(&call.args) == Effect::Read && self.policy.auto_allows(Effect::Read)
            }
            None => false,
        }
    }

    /// The answer to a call that the allowance stopped before it ran. Logged
    /// like any other answer, so that a screen which shows the call can also
    /// show what became of it.
    fn not_run(&self, call: &ToolCall) -> Result<ToolOutput> {
        self.finish(call, false, NOT_RUN.to_string(), 0)
    }

    /// Run one turn's tool calls. Returns one output per call, in order, and
    /// the allowance error if one stopped the turn early.
    /// The agent's last check, run again by the harness after a reply that
    /// changed files, with how it ended put under the last change.
    ///
    /// In test Z an agent ran tests or Python 17.5 times a run and changed
    /// files 6.8 times: a change, then a reply spent on running the same
    /// check again. Here the second of the two costs no reply.
    ///
    /// Only a command the agent itself ran in this session, which looks like
    /// a test run, and which runs without asking: one the person had to say
    /// yes to is not run again behind their back. Not when the reply ran a
    /// check of its own. A check that does not finish in a minute is not
    /// tried again.
    fn recheck_after(&self, calls: &[ToolCall], outputs: &mut [ToolOutput]) -> Result<()> {
        let mut last_check = self
            .last_check
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut checked_now = false;
        let mut changed = None;
        for (at, (call, output)) in calls.iter().zip(outputs.iter()).enumerate() {
            let command = call.args.get("command").and_then(serde_json::Value::as_str);
            match (call.name.as_str(), command) {
                ("shell", Some(command))
                    if call.args["background"].as_bool() != Some(true)
                        && crate::flags::is_test_command(command) =>
                {
                    *last_check = Some(command.to_string());
                    checked_now = true;
                }
                ("edit_file" | "write_file", _) if output.ok => changed = Some(at),
                _ => {}
            }
        }
        let (Some(at), false, Some(command)) = (changed, checked_now, last_check.clone()) else {
            return Ok(());
        };
        let args = serde_json::json!({ "command": command });
        if !self.policy.unasked("shell", &args, Effect::Irreversible)
            || crate::outside::of_call(&self.ctx.workspace, "shell", &args).is_some()
        {
            return Ok(());
        }
        let started = Instant::now();
        let ran = crate::tools::run_agent_sh(
            &self.ctx.workspace,
            &command,
            RECHECK_TIME,
            self.ctx.sandbox.as_ref(),
            &[],
            self.ctx.stop.as_deref(),
        )?;
        let ok = ran.code == Some(0);
        self.log.append(Event::Rechecked {
            command: command.clone(),
            ok,
            ms: started.elapsed().as_millis() as u64,
        })?;
        let said = if ran.timed_out {
            // too slow to run after every change: left to the agent from here
            *last_check = None;
            format!(
                "did not finish in {} seconds and will not be run for you again",
                RECHECK_TIME.as_secs()
            )
        } else if ok {
            "passed".to_string()
        } else {
            let printed = ran.combined();
            let lines: Vec<&str> = printed.lines().collect();
            let tail = lines[lines.len().saturating_sub(RECHECK_LINES)..].join("\n");
            format!(
                "failed (exit {}). Its last lines:\n{}",
                ran.code.map_or("none".to_string(), |code| code.to_string()),
                truncate(tail)
            )
        };
        outputs[at].content.push_str(&format!(
            "\n\n[From the harness: your last check was run again after this change. `{command}` {said}]"
        ));
        Ok(())
    }

    fn execute(
        &self,
        calls: &[ToolCall],
        save_points: &mut Vec<String>,
    ) -> Result<(Vec<ToolOutput>, Option<Exceeded>)> {
        let mut outputs = Vec::with_capacity(calls.len());
        let mut save = TurnSave {
            points: save_points,
            done: false,
        };
        let mut exceeded = None;
        let mut i = 0;
        while i < calls.len() {
            if exceeded.is_some() {
                outputs.push(self.not_run(&calls[i])?);
                i += 1;
                continue;
            }
            // said while the calls of this reply ran. the rest are not
            // started and nothing more is asked: before this a stop waited
            // for the reply's last call, and questions kept coming after it.
            let stopped = self
                .stop
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Relaxed));
            if stopped {
                outputs.push(self.finish(&calls[i], false, STOPPED.to_string(), 0)?);
                i += 1;
                continue;
            }

            let mut j = i;
            while j < calls.len() && self.parallel_safe(&calls[j]) {
                j += 1;
            }
            let results: Vec<Result<Result<ToolOutput, Exceeded>>> = if j - i >= 2 {
                let batch = &calls[i..j];
                i = j;
                thread::scope(|scope| {
                    let handles: Vec<_> = batch
                        .iter()
                        .map(|call| scope.spawn(move || self.run_call(call, None)))
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().expect("tool thread panicked"))
                        .collect()
                })
            } else {
                // calls that each work in a place of their own, as helpers
                // do: let through one by one, so the person is asked one
                // question at a time, and then run side by side
                let mut k = i;
                while k < calls.len() && self.works_apart(&calls[k]) {
                    k += 1;
                }
                if k - i >= 2 {
                    let batch = &calls[i..k];
                    i = k;
                    let mut let_through = Vec::with_capacity(batch.len());
                    for call in batch {
                        let_through.push(self.admit(call, Some(&mut save))?);
                    }
                    thread::scope(|scope| {
                        let waiting: Vec<_> = let_through
                            .into_iter()
                            .map(|admission| match admission {
                                Admission::Answered(answer) => Err(answer),
                                Admission::Run(admitted) => {
                                    Ok(scope.spawn(move || self.carry_out(*admitted, true)))
                                }
                            })
                            .collect();
                        waiting
                            .into_iter()
                            .map(|one| match one {
                                Err(answer) => Ok(answer),
                                Ok(handle) => handle.join().expect("tool thread panicked").map(Ok),
                            })
                            .collect()
                    })
                } else {
                    let call = &calls[i];
                    i += 1;
                    vec![self.run_call(call, Some(&mut save))]
                }
            };

            for result in results {
                match result? {
                    Ok(output) => outputs.push(output),
                    Err(e) => {
                        // one output per call, in order: this is the call's place
                        let stopped = self.not_run(&calls[outputs.len()])?;
                        outputs.push(stopped);
                        exceeded.get_or_insert(e);
                    }
                }
            }
        }
        Ok((outputs, exceeded))
    }

    /// A call whose runs in one reply can go on at the same time.
    fn works_apart(&self, call: &ToolCall) -> bool {
        self.tools.get(&call.name).is_some_and(|tool| tool.apart())
    }

    /// Gate and run one call. The outer error is a harness failure; the inner
    /// one means the allowance ran out and the call was not run.
    fn run_call(
        &self,
        call: &ToolCall,
        save: Option<&mut TurnSave<'_>>,
    ) -> Result<Result<ToolOutput, Exceeded>> {
        match self.admit(call, save)? {
            Admission::Answered(answer) => Ok(answer),
            Admission::Run(admitted) => Ok(Ok(self.carry_out(*admitted, false)?)),
        }
    }

    /// The first half of a call: the allowance, the person's hooks, the
    /// gate, and the save point before a turn's first change. What comes
    /// back is the call's answer where it is not to run, or the call as it
    /// is to run.
    fn admit(&self, call: &ToolCall, save: Option<&mut TurnSave<'_>>) -> Result<Admission> {
        let answered = |output: ToolOutput| Ok(Admission::Answered(Ok(output)));
        if let Err(exceeded) = self.budget.charge_tool_call() {
            return Ok(Admission::Answered(Err(exceeded)));
        }

        let Some(tool) = self.tools.get(&call.name) else {
            return answered(self.finish(
                call,
                false,
                format!("Unknown tool `{}`.", call.name),
                0,
            )?);
        };

        // the person's PreToolUse hooks: they may say no, ask, say yes, or change the input
        let before = match &self.hooks {
            Some(hooks) => hooks.before(&call.name, &call.args),
            None => crate::hooks::Before::default(),
        };
        if let Some(crate::hooks::Verdict::Deny(reason)) = &before.decision {
            let text = format!("Declined by a hook of the person's: {reason}");
            return answered(self.finish(call, false, text, 0)?);
        }
        let changed;
        let call = match before.input.clone() {
            Some(args) => {
                changed = ToolCall {
                    args,
                    ..call.clone()
                };
                &changed
            }
            None => call,
        };

        let effect = self.effect_here(tool.effect(&call.args), call);
        // a planning turn changes nothing and runs nothing, whatever is
        // allowed, and nobody is asked: the answer would be no
        if self.planning.load(Ordering::SeqCst)
            && matches!(effect, Effect::Write | Effect::Irreversible)
        {
            self.log.append(Event::GateDecision {
                call_id: call.id.clone(),
                tool: call.name.clone(),
                effect,
                decision: crate::effects::Decision::Denied,
            })?;
            return answered(self.finish(call, false, PLANNING.to_string(), 0)?);
        }
        let decision = match before.decision {
            Some(crate::hooks::Verdict::Allow) => crate::effects::Decision::Approved,
            Some(crate::hooks::Verdict::Ask) => self.policy.ask(&call.name, &call.args, effect),
            // a command that names a path outside the project folder: the
            // person is asked, though the shell runs without asking
            _ if crate::outside::of_call(&self.ctx.workspace, &call.name, &call.args).is_some() => {
                self.policy.decide_outside(&call.name, &call.args, effect)
            }
            _ => self.policy.decide(&call.name, &call.args, effect),
        };
        self.log.append(Event::GateDecision {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            effect,
            decision,
        })?;
        if !decision.allowed() {
            let text = format!(
                "Declined: `{}` has effect `{effect}`, which was not approved.",
                call.name
            );
            return answered(self.finish(call, false, text, 0)?);
        }

        if effect != Effect::Read {
            if let (Some(store), Some(save)) = (&self.store, save) {
                if !save.done {
                    if let Some(id) = self.save_point(store, SAVE_POINT)? {
                        save.points.push(id);
                    }
                    save.done = true;
                }
            }
        }
        Ok(Admission::Run(Box::new(Admitted {
            call: call.clone(),
            tool,
            before,
        })))
    }

    /// The second half of a call that was let through: run it, hear the
    /// person's hooks on what came of it, and write the answer down.
    /// `together` when it runs beside others of its kind from the same reply.
    fn carry_out(&self, admitted: Admitted, together: bool) -> Result<ToolOutput> {
        let Admitted { call, tool, before } = admitted;
        let call = &call;
        let started = Instant::now();
        let ctx = ToolCtx {
            together,
            // said at each call: the switch is the agent's, set after its context is made
            code_map: self.maps(),
            allowance: Some(self.budget.clone()),
            // a time limit on this work holds for what a tool starts too
            deadline: self.deadline.or(self.ctx.deadline),
            ..self.ctx.clone()
        };
        // a script's own calls take this same path, one by one: the
        // allowance, the hooks, the gate and the log hold for each of them
        let ran = if call.name == "script" {
            let made = std::sync::atomic::AtomicUsize::new(0);
            let inner = |name: &str, args: serde_json::Value| -> (bool, String) {
                let n = made.fetch_add(1, Ordering::SeqCst) + 1;
                let inner = ToolCall {
                    id: format!("{}.{n}", call.id),
                    name: name.to_string(),
                    args,
                };
                match self.run_call(&inner, None) {
                    Ok(Ok(output)) => (output.ok, output.content),
                    Ok(Err(_)) => (
                        false,
                        "The allowance is used up, so the call was not run.".to_string(),
                    ),
                    Err(error) => (false, format!("{error:#}")),
                }
            };
            crate::script::run(&ctx, &call.args, &inner).map(crate::tools::Returned::from)
        } else {
            tool.run_full(&ctx, &call.args)
        };
        let (ok, content, image, spent) = match ran {
            Ok(returned) if returned.failed => (
                false,
                truncate(format!("Error: {}", returned.text)),
                None,
                returned.spent,
            ),
            Ok(returned) => (
                true,
                truncate(returned.text),
                returned.image,
                returned.spent,
            ),
            Err(error) => (false, truncate(format!("Error: {error:#}")), None, None),
        };
        let ms = started.elapsed().as_millis() as u64;
        // what the hooks had to say goes to the model with the result, marked as theirs
        let mut content = content;
        let after = match &self.hooks {
            Some(hooks) => hooks.after(&call.name, &call.args, ok, &content),
            None => Vec::new(),
        };
        for said in before.context.iter().chain(after.iter()) {
            content.push_str("\n\n");
            content.push_str(&from_hook(said));
        }
        let mut output = self.finish(call, ok, content, ms)?;
        if let Some(spent) = spent {
            self.log.append(Event::ToolSpent {
                call_id: call.id.clone(),
                tool: call.name.clone(),
                usage: spent.usage,
                searches: spent.searches,
                model: spent.model,
            })?;
            // counted against the allowance like a reply. if this goes over,
            // the turn ends when the next reply is charged.
            let _ = self.budget.charge_tokens(spent.usage.total());
        }
        // the log keeps the tool's words, not the picture's bytes
        output.image = image;
        Ok(output)
    }

    fn finish(&self, call: &ToolCall, ok: bool, content: String, ms: u64) -> Result<ToolOutput> {
        self.log.append(Event::ToolResult {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            ok,
            output: content.clone(),
            ms,
        })?;
        Ok(ToolOutput {
            ok,
            content,
            image: None,
        })
    }
}
