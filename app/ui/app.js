// the window only shows what the engine records. every event of its log arrives here as it is written.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const pick = window.__TAURI__.dialog.open;

const $ = (id) => document.getElementById(id);
// the box the conversation scrolls in. it holds a pane for each tab, the one on screen shown
const scroller = $("transcript");
// the pane of the tab on screen: what is drawn of a conversation goes into it
let transcript = document.createElement("div");
transcript.className = "tab-pane";
transcript.append(...scroller.childNodes);
scroller.append(transcript);
const SVG = "http://www.w3.org/2000/svg";

// list prices per million tokens: prompt, output, the share a cache read costs, and for one model the
// prompt size above which everything costs five times as much. shown as list price, never as a bill.
const PRICES = {
  "claude-haiku-5-5": { prompt: 0.1, output: 0.5, read: 0.1, long: 100000 },
  "claude-sonnet-5-5": { prompt: 2, output: 10, read: 0.05 },
  "claude-opus-5-5": { prompt: 4, output: 20, read: 0.05 },
  "claude-fable-5-2": { prompt: 8, output: 40, read: 0.025 },
};
const WRITE_FOR_AN_HOUR = 2; // what writing to the one-hour cache costs, times the prompt price
const SEARCH_PRICE = 0.01; // dollars a web search, on top of its tokens. Anthropic's list price.
const WINDOW = 1000000; // tokens the current models hold at once

// what each tool is called on screen, and its icon
const TOOLS = {
  read_file: ["Read", "i-file"],
  list_dir: ["Listed", "i-list"],
  search: ["Searched", "i-search"],
  write_file: ["Wrote", "i-pencil"],
  edit_file: ["Edited", "i-pencil"],
  shell: ["Shell", "i-shell"],
  consult: ["Consult", "i-search"],
  web_search: ["Web", "i-search"],
  web_fetch: ["Fetched", "i-file"],
  skill: ["Skill", "i-file"],
  job_output: ["Job output", "i-shell"],
  job_stop: ["Stopped job", "i-shell"],
};

let folder = localStorage.getItem("folder") || "";
// the tab this page is showing. the engine keeps a session for each, and says
// which one everything it sends is about
let TAB = 0;
// what was sent as a plain value comes in `value`, beside its tab
const valueOf = (payload) => (payload !== null && typeof payload === "object" && "value" in payload ? payload.value : payload);
// the setup card while it is open: { step, only, provider, models, signing, page }
let setup = null;
let busy = false;
// how the next message is worked on: chat, plan, until or climb
let mode = "chat";
let turn = null; // the reply now being filled
let asked = null; // the question now on screen
let chosen = null; // the save point picked in the side panel
let queued = new Map(); // notes sent while the agent works, until it has read them
// where the work stands, in the agent's own words: the goal, the steps, and how long each took
let plan = { goal: "", steps: [], behind: 0, finished: false, from: new Map(), clocks: [] };
// the whole conversation, for the side panel
let all = { ms: 0, input: 0, output: 0, read: 0, dollars: 0, priced: true, files: new Set(), saves: [], noticed: null };

function short(n) {
  if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
  if (n >= 1e3) return Math.round(n / 1e3) + "k";
  return String(n);
}

function span(seconds) {
  return seconds >= 60 ? `${Math.floor(seconds / 60)}m ${seconds % 60}s` : `${seconds}s`;
}

// a request's tokens and its price, added to the turn and to the whole session. no price: the
// model has none here, so what the session cost is not known
function spend(used, dollars) {
  const read = used.cache_read_tokens || 0;
  turn.input += used.input_tokens || 0;
  turn.output += used.output_tokens || 0;
  turn.read += read;
  all.input += used.input_tokens || 0;
  all.output += used.output_tokens || 0;
  all.read += read;
  if (dollars === null) all.priced = false;
  else {
    turn.dollars += dollars;
    all.dollars += dollars;
  }
}

function money(dollars) {
  return "$" + dollars.toFixed(dollars < 0.01 ? 4 : 2);
}

function clock() {
  return new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
}

// when something happened: the time, and the day too when that is not today. a save point of
// a session reopened days later read as taken this minute.
function stamp(ms) {
  if (!ms) return clock();
  const at = new Date(ms);
  const time = at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
  if (at.toDateString() === new Date().toDateString()) return time;
  return `${at.toLocaleDateString([], { day: "numeric", month: "short" })} ${time}`;
}

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

function drawn(id, cls, box) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("class", cls);
  if (box) svg.setAttribute("viewBox", box);
  const use = document.createElementNS(SVG, "use");
  use.setAttribute("href", "#" + id);
  svg.append(use);
  return svg;
}

const icon = (id, cls) => drawn(id, "icon" + (cls ? " " + cls : ""));

// the mark stands for Ibexx wherever it speaks. no word beside it.
function mark(cls) {
  const svg = drawn("mark", cls, "0 0 24 24");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "Ibexx");
  return svg;
}

// plain text, with `code` set apart. nothing from a model is ever put in as markup.
// `code`, **bold** and web addresses inside a line. everything else stays as written.
// an address is a link only when it is http or https: a reply is the model's text, and what a
// click opens is opened on the person's machine. every run is bounded, so a long line of
// brackets cannot take time that grows with the square of its length.
const PARTS = /(`[^`\n]+`|\*\*[^*\n]+\*\*|\[[^\]\n]{1,300}\]\(https?:\/\/[^\s)]{1,2000}\)|https?:\/\/[^\s<>"'`]{1,2000})/;
function inline(node, text) {
  text.split(PARTS).forEach((part) => {
    if (!part) return;
    if (part.length > 2 && part.startsWith("`") && part.endsWith("`")) node.append(el("code", "", part.slice(1, -1)));
    else if (part.length > 4 && part.startsWith("**") && part.endsWith("**")) inline(node.appendChild(el("strong")), part.slice(2, -2));
    else if (part.startsWith("[") && /\]\(https?:\/\/[^\s)]+\)$/.test(part)) {
      // [words](address)
      const cut = part.lastIndexOf("](");
      node.append(link(part.slice(cut + 2, -1), part.slice(1, cut)));
    } else if (/^https?:\/\//.test(part)) {
      const address = bare(part);
      node.append(link(address, address));
      if (address.length < part.length) node.append(document.createTextNode(part.slice(address.length)));
    } else node.append(document.createTextNode(part));
  });
}

// a bare address ends where the sentence around it goes on: the full stop or comma after it,
// or a bracket it did not open, is not part of it
function bare(raw) {
  let address = raw;
  while (address.length > 8) {
    const last = address.at(-1);
    const opened = { ")": "(", "]": "[", "}": "{" }[last];
    if (".,;:!?*_'\"".includes(last)) address = address.slice(0, -1);
    else if (opened && address.split(last).length > address.split(opened).length) address = address.slice(0, -1);
    else break;
  }
  return address;
}

// an address in a reply. a click hands it to the app, which opens it in the person's own
// browser. the window itself never leaves its page.
function link(address, words) {
  const a = el("a", "link", words);
  a.href = address;
  a.title = address;
  a.onclick = (event) => {
    event.preventDefault();
    invoke("open_link", { url: address }).catch((problem) => ($("state").textContent = String(problem)));
  };
  return a;
}
// no click of any kind takes the window to another page: not a middle click, not one with a key held
for (const kind of ["click", "auxclick"]) {
  document.addEventListener(kind, (event) => {
    if (event.target instanceof Element && event.target.closest("a[href]")) event.preventDefault();
  });
}

const ROW = /^\s*\|.*\|\s*$/;
// tried on a trimmed line. with blanks that two parts of it could both take, a long run of
// spaces in a reply took time that grew with the square of its length.
const RULE = /^\|?[ \t]*:?-{2,}:?(?:[ \t]*\|[ \t]*:?-{2,}:?)*[ \t]*\|?$/;
const ITEM = /^\s*([-*]|\d+[.)])\s+/;
const HEAD = /^#{1,4}\s+/;
const cells = (line) => line.trim().replace(/^\||\|$/g, "").split("|").map((cell) => cell.trim());

// the reply as the model wrote it, with what it marks up shown as such: paragraphs, lists, tables,
// headings and fenced code. built node by node, so nothing in the text can become markup of its own.
function prose(node, text) {
  const lines = text.replace(/\r/g, "").split("\n");
  const fence = (n) => lines[n].trim().startsWith("```");
  const table = (n) => ROW.test(lines[n]) && n + 1 < lines.length && RULE.test(lines[n + 1].trim());
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) {
      i += 1;
    } else if (fence(i)) {
      const code = [];
      for (i += 1; i < lines.length && !fence(i); i += 1) code.push(lines[i]);
      i += 1;
      node.append(el("pre", "", code.join("\n")));
    } else if (table(i)) {
      const grid = el("table");
      const head = grid.appendChild(el("thead")).appendChild(el("tr"));
      for (const cell of cells(line)) inline(head.appendChild(el("th")), cell);
      const body = grid.appendChild(el("tbody"));
      for (i += 2; i < lines.length && ROW.test(lines[i]); i += 1) {
        const row = body.appendChild(el("tr"));
        for (const cell of cells(lines[i])) inline(row.appendChild(el("td")), cell);
      }
      node.append(grid);
    } else if (ITEM.test(line)) {
      const list = el(/^\s*\d/.test(line) ? "ol" : "ul");
      // a line set in under an item goes on with that item
      for (; i < lines.length && (ITEM.test(lines[i]) || /^\s{2,}\S/.test(lines[i])); i += 1) {
        if (ITEM.test(lines[i])) inline(list.appendChild(el("li")), lines[i].replace(ITEM, ""));
        else inline(list.lastChild, " " + lines[i].trim());
      }
      node.append(list);
    } else if (HEAD.test(line)) {
      inline(node.appendChild(el("p", "head")), line.replace(HEAD, ""));
      i += 1;
    } else {
      const para = [];
      for (; i < lines.length && lines[i].trim() && !ITEM.test(lines[i]) && !HEAD.test(lines[i]) && !fence(i) && !table(i); i += 1) para.push(lines[i]);
      inline(node.appendChild(el("p")), para.join("\n"));
    }
  }
}

// the view follows the work only while it is at the bottom. a person who scrolled up to read
// an earlier step was thrown back down by every piece of text that came in.
let pinned = true;
scroller.addEventListener("scroll", () => {
  pinned = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  // back at the bottom, what finished is in view
  if (pinned) hideUnread();
});
function follow(always = false) {
  if (always) {
    pinned = true;
    hideUnread();
  }
  if (pinned) scroller.scrollTop = scroller.scrollHeight;
}

// the unread guard: work that finished while the person read further up is said in one line
// above the message box, so the view does not move and nothing goes by unseen
function showUnread(text, open) {
  $("unread-text").textContent = text;
  $("unread").hidden = false;
  $("unread-open").onclick = () => {
    hideUnread();
    open();
  };
}
function hideUnread() {
  $("unread").hidden = true;
}

function showFolder() {
  $("folder-name").textContent = folder ? folder.split(/[\\/]/).filter(Boolean).pop() : "Choose a folder";
  $("folder").title = folder || "Choose the project folder";
  showRules();
  showSessions();
  showSkills(false);
}

// the folder's earlier sessions, the one worked in most recently first. a click reopens one.
// one that came with the folder holds a conversation nobody here had: it is marked, listed
// below the person's own, and opens on a second press, which the first one explains.
async function showSessions() {
  const list = $("p-sessions");
  const asked = folder;
  const past = folder ? await invoke("sessions", { tab: TAB, workspace: folder }).catch(() => []) : [];
  // asked of another folder, the list is that folder's
  if (folder !== asked) return;
  list.replaceChildren();
  if (!past || !past.length) list.append(el("li", "none", "None yet"));
  for (const session of past || []) {
    const came = session.ours === false;
    const row = el("li", session.current ? "chosen" : "");
    row.title = session.last ? `${session.first}\nLast said: ${session.last}` : session.first;
    // its date is the folder's word too, so the mark stands where the date would
    const when = el("span", "when", came ? "came with the folder" : session.ago);
    row.append(el("span", "what", session.first), when);
    if (came) {
      row.classList.add("came");
      row.title = `Not started on this computer. The agent would take it for your own conversation.\n${row.title}`;
    }
    row.onclick = () => {
      if (came && !row.classList.contains("sure")) {
        row.classList.add("sure");
        when.textContent = "not yours: press again to open";
        return;
      }
      reopen(session.name);
    };
    // a press that was not meant does not stay half made
    row.onmouseleave = () => {
      if (!row.classList.contains("sure")) return;
      row.classList.remove("sure");
      when.textContent = "came with the folder";
    };
    list.append(row);
  }
}

// make an earlier session the one on screen: the engine hands back its log, and the window
// shows it the way it showed the work the first time
let replaying = false; // an earlier session is being drawn from its log

async function reopen(name) {
  if (busy || starting) return;
  let opened;
  // a message sent while the session opens would go to the one being left
  starting = true;
  try {
    opened = await invoke("open_session", { tab: TAB, workspace: folder, name });
  } catch (problem) {
    $("state").textContent = String(problem);
    return;
  } finally {
    starting = false;
  }
  const records = opened.records;
  resetConversation();
  replaying = true;
  let began = 0;
  let last = 0;
  let working = false; // the reply before this one asked for tools, so the turn is still going
  let ended = null; // how the log says the turn ended
  // the model the log says the turns ran on. none for a session from before that was written
  // down: its cost is then unknown, and not a guess from the model picked today.
  let ranOn = "";
  const unanswered = new Set(); // calls the reply asked for that have no result yet
  // the flags the record raised, by the place each was raised at
  const flagsAt = new Map();
  for (const flag of opened.flags || []) flagsAt.set(flag.at, [...(flagsAt.get(flag.at) || []), flag]);
  // how a turn ended, from the word the log has for it. every turn was drawn as finished
  // before: one that broke with an error or was stopped looked as if it had simply ended.
  const ending = (reason) => {
    if (!reason || reason === "done" || reason === "planned") return { stop: "done", error: null };
    if (reason.startsWith("error: ")) return { stop: "error", error: reason.slice(7) };
    if (reason === "stopped") return { stop: "stopped", error: null };
    if (reason === "max_turns") return { stop: "turn limit", error: null };
    return { stop: reason.replace(/^budget: /, ""), error: null };
  };
  const close = () => {
    if (!turn) return;
    // how long the turn took then, not how long it took to draw it now
    turn.started = Date.now() - Math.max(0, last - began);
    onFinished({ text: null, ...ending(ended), next: null });
    ended = null;
    unanswered.clear();
  };
  for (const [index, record] of records.entries()) {
    const said = record.type === "session_start" ? record.task : record.type === "user_message" ? record.text : null;
    // a turn that was cut off (the app closed, the program killed) left calls that never got
    // a result. what the person said after that is the message the conversation was carried
    // on with, not a note to the turn that was cut.
    const cut = unanswered.size > 0 && !records.slice(index + 1).some((later) => later.type === "tool_result" && unanswered.has(later.call_id));
    if (said !== null && turn && working && !cut) {
      // said while the agent was at work: it was a note, read at its next step
      const line = el("li", "step noted read");
      const words = el("span", "target", said);
      words.title = said;
      line.append(icon("i-note"), el("span", "verb", "Note"), words, el("span", "took", "Read"));
      turn.steps.append(line);
    } else if (said !== null) {
      close();
      open(said, [], record.pictures || 0, record.ts_ms || 0, ranOn);
      began = record.ts_ms || 0;
      working = false;
    } else if (record.type === "model") {
      ranOn = record.name;
    } else if (record.type === "ran") {
      // a command the person ran themselves, between two messages
      close();
      showRan(record.command, { output: record.output, code: record.code, timed_out: false });
    } else {
      if (record.type === "model_response") working = record.tool_calls.length > 0 && !(record.text && closesThePlan(record.tool_calls));
      // the turn ended there, stopped or broken off. what the person said next is a message.
      if (record.type === "session_end") {
        working = false;
        ended = record.reason;
      }
      if (record.type === "model_response") for (const call of record.tool_calls) unanswered.add(call.id);
      if (record.type === "tool_result") unanswered.delete(record.call_id);
      onEvent(record);
      if (turn) turn.flags.push(...(flagsAt.get(index) || []));
    }
    last = record.ts_ms || last;
  }
  close();
  replaying = false;
  // where the work stood when it was left. set after the page was cleared: sent ahead of the
  // log it was wiped with everything else.
  // the person's word on its choices, before the plan that lists them is drawn
  camp.approved = new Set(opened.verdicts?.approved || []);
  camp.rejected = new Set(opened.verdicts?.rejected || []);
  if (opened.status) onStatus(opened.status);
  // a note written as the last turn ended, which nobody read: back to the person
  if (opened.unread && !$("message").value.trim()) $("message").value = opened.unread;
  showSessions();
}

// whose skills are read. the side panel says how many, and the box asks which of the person's
// other tools to take them from: once, when some are found and they have not chosen, and again
// whenever they press the row.
async function showSkills(ask) {
  const found = await invoke("skills", { workspace: folder || null }).catch(() => null);
  if (!found || !found.sources) return;
  const read = found.sources.filter((source) => source.on).reduce((sum, source) => sum + source.count, 0);
  $("p-skills").textContent = read ? String(read) : "None";
  const others = found.sources.filter((source) => source.count && !["ibexx", "project"].includes(source.word));
  if (!others.length || (found.chosen && !ask)) return;
  // a model comes first: one box at a time
  if (!ask && (setup || !(await invoke("connected", { model: $("model").value })))) return;
  const rows = $("skills-rows");
  rows.replaceChildren();
  for (const source of others) {
    const button = el("button", "skill-switch");
    button.dataset.word = source.word;
    button.setAttribute("aria-pressed", String(source.on));
    button.append(el("span", "", String(source.count)), el("i"));
    button.onclick = () => button.setAttribute("aria-pressed", String(button.getAttribute("aria-pressed") !== "true"));
    const cell = el("dd");
    cell.append(button);
    rows.append(el("dt", "", source.name), cell);
  }
  // the sources that are not asked about stay as they are
  $("skills").dataset.rest = found.sources
    .filter((source) => source.on && !others.includes(source))
    .map((source) => source.word)
    .join(" ");
  $("skills").querySelector(".problem")?.remove();
  $("skills").hidden = false;
}

// which rules files a session in this folder starts with, shown before anything is sent
function showRules(from) {
  const say = (names) => ($("p-rules").textContent = names && names.length ? names.join(", ") : "None");
  if (from) return say(from);
  if (!folder) return say([]);
  invoke("rules", { workspace: folder }).then(say, () => say([]));
}

// what a press of the button starts, and what the box asks for
function showGo() {
  const word = busy ? "Stop" : mode === "climb" ? "Start climb" : "Send";
  $("go-text").textContent = word;
  // the word is hidden in a narrow window: the button keeps it as its name
  $("go").setAttribute("aria-label", word);
  // a note in a climb holds for every try from here on, not for one step
  $("message").placeholder = busy ? (turn?.climb ? "Add a note for this climb" : "Add a note for its next step") : mode === "climb" ? "What should score better?" : "Ask anything, ! to run a command.";
}

function setBusy(now, state) {
  busy = now;
  const any = transcript.querySelector(".turn") !== null;
  $("go-icon").setAttribute("href", now ? "#i-stop" : "#i-send");
  $("go").classList.toggle("stop", now);
  $("go").title = now ? "Stop. With Gemini and custom addresses, the reply being written comes in first" : "Send (Enter)";
  showGo();
  $("state").textContent = state || (now ? "Working" : "Ready");
  void any;
  showTabs();
}

// `summed` is for a tool's own requests, which the log gives as one total. the higher price for
// a long prompt goes by the size of a single request, and ten requests of 20,000 tokens are not
// one of 200,000: priced as one, a helper's cost read five times too high.
function cost(model, usage, summed = false) {
  const price = PRICES[model];
  if (!price) return null;
  const read = usage.cache_read_tokens || 0;
  const written = usage.cache_write_tokens || 0;
  const rest = usage.input_tokens - read - written;
  const times = !summed && price.long && usage.input_tokens > price.long ? 5 : 1;
  return (times * (rest * price.prompt + read * price.prompt * price.read + written * price.prompt * WRITE_FOR_AN_HOUR + usage.output_tokens * price.output)) / 1e6;
}

// ------------------------------------------------------------ the side panel

// the engine sends the plan already held against what happened
function onStatus(status) {
  plan.goal = status.goal || "";
  plan.steps = status.steps || [];
  plan.behind = status.calls_since || 0;
  plan.finished = Boolean(status.finished);
  // what is listed under a step is what was done since the reply that took it in hand
  for (const step of plan.steps) {
    if (step.state !== "doing") plan.from.delete(step.text);
    else if (!plan.from.has(step.text)) plan.from.set(step.text, turn ? turn.replyStart : 0);
  }
  showPlan();
}

// how long a step has been in hand, counting on while its clock runs
function stepTime(step) {
  const ms = step.ms + (step.since && busy ? Math.max(0, Date.now() - step.since) : 0);
  return step.state !== "todo" && ms >= 1000 ? span(Math.round(ms / 1000)) : "";
}

// once a second while the agent works: move the clocks, and nothing else
function tick() {
  if (!busy) return;
  for (const [node, step] of plan.clocks) node.textContent = stepTime(step);
  $("p-time").textContent = span(Math.round((all.ms + (turn ? Date.now() - turn.started : 0)) / 1000));
}
setInterval(tick, 1000);

function showPlan() {
  $("plan-goal").textContent = plan.goal || "No plan yet";
  $("plan-goal").classList.toggle("none", !plan.goal);
  // the plan is the agent's word, and its last word may be some steps old. said whenever something on
  // the plan is still open: that is when an old plan misleads.
  const unfinished = plan.steps.some((step) => step.state !== "done");
  $("plan-age").hidden = !(unfinished && plan.behind >= 4);
  $("plan-age").textContent = `Plan last updated ${plan.behind} steps ago`;
  const tree = $("plan-steps");
  tree.replaceChildren();
  plan.clocks = [];
  for (const step of plan.steps) {
    // a tick is only drawn plain when the agent said done and nothing sent with that word failed
    // an open step after the agent has finished is one it never reported on: not done, and not known to be left
    const look = step.state === "todo" && plan.finished ? "unsaid" : step.state !== "done" ? step.state : step.unconfirmed ? "unconfirmed" : step.assumed ? "assumed" : "done";
    const row = el("li", look + (look === "doing" && !busy ? " idle" : ""));
    const glyph = { done: "i-check", assumed: "i-check", unconfirmed: "i-warn", doing: "i-working", todo: "i-todo", unsaid: "i-unsaid" }[look];
    row.append(icon(glyph), el("span", "what", step.text));
    if (look === "unconfirmed") row.title = "Ticked in the same reply that carried its work, and that work failed";
    if (look === "assumed") row.title = "Taken as done: the agent finished without saying so";
    if (look === "unsaid") row.title = "The agent finished without saying whether this was done";
    const took = el("span", "took", stepTime(step));
    if (step.since) plan.clocks.push([took, step]);
    row.append(took);
    const under = el("div", "under");
    if (step.decided) {
      const note = el("div", "decided");
      note.title = "A choice the agent says it made on its own";
      note.append(icon("i-decided", "small"), el("span", "", step.decided));
      under.append(note);
    }
    // under the step in hand: what the record shows it doing, newest last
    if (step.state === "doing" && turn) {
      for (const fact of turn.facts.slice(plan.from.get(step.text) || 0).slice(-3)) {
        const line = el("div", "fact");
        const target = el("span", "", `${fact.verb} ${fact.target}`.trim());
        target.title = target.textContent;
        line.append(icon(fact.glyph, "small"), target);
        under.append(line);
      }
    }
    if (under.children.length) row.append(under);
    tree.append(row);
  }
  // the choices are the plan's: they change with it
  showChoices();
}

function showPanel() {
  showPlan();
  $("p-time").textContent = span(Math.round((all.ms + (busy && turn ? Date.now() - turn.started : 0)) / 1000));
  $("p-tokens").textContent = short(all.input + all.output);
  $("p-cache").textContent = all.input ? Math.round((100 * all.read) / all.input) + "%" : "0%";
  $("p-cost").textContent = all.priced ? money(all.dollars) : "Unknown";

  const files = $("p-files");
  files.replaceChildren();
  if (!all.files.size) files.append(el("li", "none", "None yet"));
  for (const path of all.files) {
    const row = el("li", path === diffOf ? "file shown" : "file");
    const name = el("span", "path", path);
    name.title = `${path}\nClick to see what changed in it`;
    row.append(icon("i-file", "small dim"), name);
    row.onclick = () => showDiff(path);
    files.append(row);
  }

  const saves = $("p-saves");
  saves.replaceChildren();
  // a folder too big for save points: said here, where save points are looked for, and in a
  // few words at the foot of the window. in the conversation it stayed in sight for good
  if (all.savesOff) saves.append(el("li", "none off", `Off here: ${all.savesOff.toLocaleString()} files, more than 20,000. A .gitignore can leave some out.`));
  else if (!all.saves.length) saves.append(el("li", "none", "None yet"));
  for (const save of all.saves) {
    const row = el("li", save.id === chosen ? "chosen" : "");
    row.title = save.label === "start" ? "Before the first message was worked on" : save.label === "kept" ? "What the folder held before a restore" : "Before a step that changed files";
    row.append(el("span", "", save.id.slice(0, 7)), el("span", "when", save.when));
    row.onclick = () => {
      chosen = chosen === save.id ? null : save.id;
      disarm();
      showPanel();
    };
    saves.append(row);
  }
  $("restore").disabled = !chosen || busy;
  showChoices();
  showAgents();
  // the files the agent has been in are lit on the map, as it goes
  if (camp.part === "map") lightMaps();
}

// ------------------------------------------------------------ basecamp's parts

// the parts of the side panel, one shown at a time, in the order the person keeps
const CAMP_PARTS = { now: "Now", done: "Done", choices: "Assumptions", agents: "Agents", history: "History", dashboard: "Dashboard", map: "Code map" };
const layout = (() => {
  const all = Object.keys(CAMP_PARTS);
  try {
    const kept = JSON.parse(localStorage.getItem("basecamp") || "{}");
    const order = (kept.order || []).filter((part) => all.includes(part));
    for (const part of all) if (!order.includes(part)) order.push(part);
    // now stays: a panel with every part hidden would show nothing
    return { order, hidden: new Set((kept.hidden || []).filter((part) => all.includes(part) && part !== "now")) };
  } catch {
    return { order: all, hidden: new Set() };
  }
})();
// what basecamp knows of this conversation beyond the plan: finished requests, the person's verdicts
// on the agent's choices, what the person said, and the helpers sent
// lit: the files the agent read or changed in this conversation, for the code map; at: the last of them
let camp = { part: "now", cards: [], approved: new Set(), rejected: new Set(), rejecting: null, corrected: new Map(), correcting: null, said: [], helpers: new Map(), lit: new Set(), at: "" };

const fileName = (path) => path.split(/[\\/]/).filter(Boolean).pop() || path;

function keepLayout() {
  localStorage.setItem("basecamp", JSON.stringify({ order: layout.order, hidden: [...layout.hidden] }));
}

function showPart(name) {
  camp.part = name;
  closeCustomize();
  for (const button of document.querySelectorAll("#parts .part[data-part]")) {
    const on = button.dataset.part === name;
    button.classList.toggle("on", on);
    button.setAttribute("aria-pressed", String(on));
  }
  for (const pane of document.querySelectorAll("#panel .pane")) pane.hidden = pane.dataset.part !== name;
  if (name === "dashboard") refreshClimb();
  if (name === "map") loadMap();
}

function placeParts() {
  const nav = $("parts");
  const spacer = nav.querySelector(".spacer");
  for (const part of layout.order) {
    const button = nav.querySelector(`.part[data-part="${part}"]`);
    button.hidden = layout.hidden.has(part);
    nav.insertBefore(button, spacer);
  }
  if (layout.hidden.has(camp.part)) showPart("now");
}

function showCustomize() {
  const list = $("customize-list");
  list.replaceChildren();
  const move = (from, to) => {
    [layout.order[from], layout.order[to]] = [layout.order[to], layout.order[from]];
    keepLayout();
    placeParts();
    showCustomize();
  };
  layout.order.forEach((part, at) => {
    const row = el("li");
    // the same small switch as the gate's rows
    const shown = el("button", "skill-switch");
    shown.append(el("i"));
    shown.setAttribute("aria-pressed", String(!layout.hidden.has(part)));
    shown.disabled = part === "now";
    shown.setAttribute("aria-label", `Show ${CAMP_PARTS[part]}`);
    shown.onclick = () => {
      if (layout.hidden.has(part)) layout.hidden.delete(part);
      else layout.hidden.add(part);
      shown.setAttribute("aria-pressed", String(!layout.hidden.has(part)));
      keepLayout();
      placeParts();
    };
    const up = el("button");
    up.append(icon("i-up"));
    up.setAttribute("aria-label", `Move ${CAMP_PARTS[part]} up`);
    up.disabled = at === 0;
    up.onclick = () => move(at, at - 1);
    const down = el("button");
    down.append(icon("i-downarrow"));
    down.setAttribute("aria-label", `Move ${CAMP_PARTS[part]} down`);
    down.disabled = at === layout.order.length - 1;
    down.onclick = () => move(at, at + 1);
    row.append(el("span", "part-name", CAMP_PARTS[part]), shown, up, down);
    list.append(row);
  });
}

// the first sentence of a reply, plain: the one line of the agent's on its card
function firstSentence(text) {
  const plain = String(text || "").replace(/[*_`#>|]/g, "").replace(/\s+/g, " ").trim();
  const end = plain.search(/[.!?](\s|$)/);
  const sentence = end >= 0 ? plain.slice(0, end + 1) : plain;
  return sentence.length > 140 ? sentence.slice(0, 139) + "…" : sentence;
}

// a card for a request once it is finished: what the harness saw first, then one line of the agent's.
// it is unread until the person opens it; a session drawn again from its log was read before.
function addCard(t, finished) {
  const lines = [...t.lines.values()];
  const wrote = lines
    .filter((line) => (line.dataset.tool === "write_file" || line.dataset.tool === "edit_file") && !line.classList.contains("failed") && !line.classList.contains("declined"))
    .map((line) => line.dataset.path);
  const card = {
    title: t.said.split("\n")[0],
    result: finished.error ? "failed" : finished.stop !== "done" ? "stopped" : "",
    files: [...new Set(wrote)],
    failed: lines.filter((line) => line.classList.contains("failed")).length,
    steps: t.tools,
    dollars: t.dollars,
    secs: Math.round((Date.now() - t.started) / 1000),
    words: firstSentence(t.replyText),
    box: t.box,
    unread: !replaying,
    open: false,
  };
  camp.cards.unshift(card);
  showCards();
  // what the folder itself says changed since the request began, a command's work included
  if (!replaying && t.since && folder) {
    invoke("changed_files", { workspace: folder, id: t.since })
      .then((now) => {
        if (!Array.isArray(now)) return;
        card.files = now;
        showCards();
      })
      .catch(() => {});
  }
}

function showCards() {
  const list = $("done-list");
  list.replaceChildren();
  if (!camp.cards.length) list.append(el("li", "none", "Nothing finished yet"));
  for (const card of camp.cards) {
    const row = el("li", "card" + (card.unread ? " unread" : "") + (card.open ? " open" : ""));
    const head = el("button", "head");
    head.title = card.title;
    head.setAttribute("aria-expanded", String(card.open));
    head.append(el("span", "title", card.title));
    if (card.result) head.append(el("span", "result", card.result));
    head.onclick = () => {
      card.open = !card.open;
      card.unread = false;
      showCards();
    };
    row.append(head);
    if (card.open) {
      const facts = el("dl", "facts");
      const fact = (name, value) => facts.append(el("dt", "", name), el("dd", "", value));
      fact("Changed", !card.files.length ? "nothing" : card.files.length <= 2 ? card.files.map(fileName).join(", ") : `${card.files.length} files`);
      if (card.failed) fact("Failed", `${card.failed} of ${card.steps} steps`);
      fact("Cost", `${card.dollars === null ? "unknown" : money(card.dollars)} · ${span(card.secs)}`);
      row.append(facts);
      if (card.words) row.append(el("p", "words", card.words));
      const go = el("button", "goto", "Show in the conversation");
      go.onclick = () => card.box.scrollIntoView({ block: "start" });
      row.append(go);
    }
    list.append(row);
  }
  const unread = camp.cards.filter((card) => card.unread).length;
  $("done-count").textContent = unread ? String(unread) : "";
  $("done-count").closest("button").setAttribute("aria-label", unread ? `Done, ${unread} unread` : "Done");
}

// a choice turned down: the agent is told, in the person's words, what to do instead. while it
// works that is a note it reads at its next step; between turns it waits in the message box.
function rejectChoice(choice, instead) {
  camp.rejected.add(choice);
  invoke("judge", { tab: TAB, choice, approved: false }).catch(() => {});
  camp.rejecting = null;
  const words = `Do not keep this choice: "${choice}". Instead: ${instead}`;
  tellAgent(words);
}

// what each kind of finding is called on screen
const NOTICED_WORDS = {
  "new package": "New package",
  "stub left": "Unfinished",
  "test weakened": "Weakened test",
  "test deleted": "Deleted test",
  "new file": "Created",
  "deleted file": "Deleted",
  changed: "Edited",
};

// an assumption corrected in place: kept as the person wrote it, and the agent told
function correctChoice(choice, now) {
  camp.corrected.set(choice, now);
  invoke("judge", { tab: TAB, choice, approved: false }).catch(() => {});
  camp.correcting = null;
  tellAgent(`Change this assumption: "${choice}". Make it: ${now}`);
}

// what the person said about an assumption: a note the agent reads at its next step while it
// works, and the message box between turns
function tellAgent(words) {
  if (busy && turn) steer(words);
  else {
    $("message").value = words;
    $("message").focus();
  }
  showChoices();
}

function showChoices() {
  const list = $("choice-list");
  list.replaceChildren();
  const choices = [...new Set(plan.steps.map((step) => step.decided).filter(Boolean))];
  if (!choices.length) list.append(el("li", "none", "None yet"));
  for (const choice of choices) {
    const corrected = camp.corrected.get(choice);
    const row = el("li", camp.approved.has(choice) || corrected ? "approved" : camp.rejected.has(choice) ? "rejected" : "");
    if (camp.correcting === choice) {
      // the line itself becomes the box: Enter keeps the new words, Esc the old
      const box = el("input", "fix");
      box.value = choice;
      box.setAttribute("aria-label", "Correct this assumption");
      box.onkeydown = (event) => {
        if (event.key === "Enter" && box.value.trim() && box.value.trim() !== choice) correctChoice(choice, box.value.trim());
        if (event.key === "Escape" || (event.key === "Enter" && box.value.trim() === choice)) camp.correcting = null;
        if (event.key === "Enter" || event.key === "Escape") showChoices();
      };
      row.append(box);
      list.append(row);
      continue;
    }
    const what = el("span", "what", corrected || choice);
    if (!camp.approved.has(choice) && !corrected && !camp.rejected.has(choice)) {
      what.classList.add("editable");
      what.title = "Correct it";
      what.onclick = () => {
        camp.correcting = choice;
        camp.rejecting = null;
        showChoices();
        list.querySelector("input.fix")?.select();
      };
    }
    row.append(what);
    if (camp.approved.has(choice) || corrected) {
      const yes = icon("i-check", "verdict");
      yes.setAttribute("aria-label", "Approved");
      row.append(yes);
    } else if (!camp.rejected.has(choice)) {
      const yes = el("button", "judge");
      yes.append(icon("i-check"));
      yes.title = "Approve";
      yes.setAttribute("aria-label", "Approve");
      yes.onclick = () => {
        camp.approved.add(choice);
        // kept with the session: held here alone, the tick was gone when the session was opened again
        invoke("judge", { tab: TAB, choice, approved: true }).catch(() => {});
        showChoices();
      };
      const no = el("button", "judge");
      no.append(icon("i-cross"));
      no.title = "Reject and say what instead";
      no.setAttribute("aria-label", "Reject");
      no.onclick = () => {
        camp.rejecting = choice;
        showChoices();
        list.querySelector("input")?.focus();
      };
      row.append(yes, no);
      if (camp.rejecting === choice) {
        const instead = el("input");
        instead.placeholder = "Instead?";
        instead.setAttribute("aria-label", "What to do instead");
        instead.onkeydown = (event) => {
          if (event.key === "Enter" && instead.value.trim()) rejectChoice(choice, instead.value.trim());
          if (event.key === "Escape") {
            camp.rejecting = null;
            showChoices();
          }
        };
        row.append(instead);
      }
    }
    list.append(row);
  }
  // what the files say that the agent did not: what the folder was found to hold (a package
  // added, a stub, a weakened test), then files that changed which no step of the plan, no
  // choice and no message of the person's names
  const named = [plan.goal, ...plan.steps.flatMap((step) => [step.text, step.decided || ""]), ...camp.said].join("\n").toLowerCase();
  const unnamed = (path) => !named.includes(path.toLowerCase()) && !named.includes(fileName(path).toLowerCase());
  const found = all.noticed || [...all.files].map((path) => ({ kind: "changed", thing: path, path, plain: true }));
  const rows = found.filter((one) => !one.plain || (plan.steps.length && unnamed(one.path)));
  $("unplanned-part").hidden = !rows.length;
  const unplanned = $("unplanned");
  unplanned.replaceChildren();
  for (const one of rows) {
    const row = el("li", "outside");
    const name = el("span", one.thing === one.path ? "path" : "path thing", one.thing);
    name.title = one.path;
    const show = el("button", "show", "Show");
    show.title = "See what changed in it";
    show.onclick = () => showDiff(one.path);
    row.append(el("span", "kind", NOTICED_WORDS[one.kind] || one.kind), name, show);
    unplanned.append(row);
  }
}

// ------------------------------------------------------------ the climb dashboard

// a climb run on the command line writes its record as it goes; while the dashboard is open the
// app reads it every few seconds, so the climb is watched here as it runs
const number = (value) => (value === null || value === undefined ? "" : String(Number(value.toFixed(4))));

async function refreshClimb() {
  if (!folder) return showClimb(null);
  showClimb(await invoke("climb_record", { workspace: folder }).catch(() => null));
}

function showClimb(events) {
  const start = (events || []).find((event) => event.type === "start");
  $("climb-none").hidden = !!start;
  $("climb-shown").hidden = !start;
  if (!start) return;
  const attempts = events.filter((event) => event.type === "attempt");
  const end = events.find((event) => event.type === "end");
  $("climb-title").title = start.task;
  // a reviewer decided and no command scored: the record's figures only count the tries kept.
  // a try kept stands tall, the others are stubs, and no number is shown
  const judged = !!start.judged;
  const bars = [
    { value: judged ? null : start.score.value, kind: "start", held: start.holdout ? start.holdout.value : null, name: "Start" },
    ...attempts.map((attempt) => ({
      value: judged ? (attempt.verdict === "kept" ? 1 : null) : attempt.score ? attempt.score.value : null,
      kind: attempt.verdict === "kept" ? "kept" : "other",
      held: attempt.holdout ? attempt.holdout.value : null,
      name: `Attempt ${attempt.attempt}, ${attempt.verdict.replace(/_/g, " ")}`,
    })),
  ];
  const values = bars.flatMap((bar) => [bar.value, bar.held]).filter((value) => value !== null);
  const high = values.length ? Math.max(...values) : 1;
  const low = values.length ? Math.min(...values) : 1;
  // the lowest value keeps a short bar, so a bar is never mistaken for a missing score
  const floor = low - (high - low || Math.abs(high) || 1) * 0.2;
  const top = 12;
  const base = 130;
  const y = (value) => (high === floor ? base - 60 : base - ((value - floor) / (high - floor)) * (base - top));
  const width = 296;
  const step = width / bars.length;
  const bar = Math.max(2, Math.min(20, step - 6));
  const svg = $("climb-chart");
  const made = (tag, attrs) => {
    const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
    return node;
  };
  svg.replaceChildren(made("line", { class: "axis", x1: 0, y1: base, x2: width, y2: base }));
  const held = [];
  bars.forEach((one, at) => {
    const x = at * step + (step - bar) / 2;
    // an attempt with no score gets a stub, not a height
    const height = one.value === null ? 3 : Math.max(3, base - y(one.value));
    const rect = made("rect", { class: one.kind, x, y: base - height, width: bar, height, rx: 2 });
    const tip = made("title", {});
    tip.textContent = judged ? one.name : one.value === null ? `${one.name}: no score` : `${one.name}: ${number(one.value)}`;
    rect.append(tip);
    svg.append(rect);
    if (one.held !== null) held.push(`${x + bar / 2},${y(one.held)}`);
  });
  if (held.length > 1) svg.append(made("polyline", { class: "held", points: held.join(" ") }));
  const kept = attempts.filter((attempt) => attempt.verdict === "kept");
  const better = (a, b) => (start.goal === "min" ? a < b : a > b);
  const best = judged
    ? null
    : end
    ? end.best_score
    : kept.reduce((so, attempt) => (better(attempt.score.value, so) ? attempt.score.value : so), start.score.value);
  const lastHeld = [...bars].reverse().find((one) => one.held !== null);
  svg.setAttribute(
    "aria-label",
    judged ? `Tries kept by a reviewer: ${kept.length} of ${attempts.length}` : `Score by attempt: ${kept.length} of ${attempts.length} kept, best ${number(best)}${lastHeld ? `, held-out ${number(lastHeld.held)}` : ""}`,
  );
  const rows = $("climb-rows");
  rows.replaceChildren();
  const row = (name, value, kind) => rows.append(el("dt", kind || "", name), el("dd", "", value));
  if (judged) row("Judged", "by a reviewer");
  else row("Best", number(best));
  row("Kept", `${kept.length} of ${attempts.length}`);
  if (start.noise !== undefined && start.noise !== null) row("Noise", number(start.noise));
  if (lastHeld) row("Held-out", number(lastHeld.held), "held");
  if (!end) row("Running", `${attempts.length} of ${start.attempts}`);
}

setInterval(() => {
  if (camp.part === "dashboard" && !document.hidden) refreshClimb();
}, 3000);

// ------------------------------------------------------------ the code map, drawn
// topo as ground. a file is a summit, as high as the rest of the code leans on it, and the lines
// round it are lines of equal height, as on a walker's map. a folder's files share a range, and
// files that use each other stand near each other. the same code gives the same ground: where a
// file stands comes from its path and its links, and nothing is left to chance.
//
// the map is for doing things with, not for looking at: a file picked on it says what it uses
// and what uses it by name, can be put into the message, traced to another file, and asked how
// far a change to it reaches.
const MAP_PEAKS = 300;
// the tools that put the agent in a file
const MAP_TOOLS = ["read_file", "edit_file", "write_file"];
const SVG_NS = "http://www.w3.org/2000/svg";
function shape(tag, attrs = {}) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
  return node;
}
// a path as the map writes it: below the folder, with forward slashes. the agent may name a file
// whole, from the drive down, and that is the same file
function mapPath(path) {
  const plain = String(path || "").replace(/\\/g, "/");
  const top = folder.replace(/\\/g, "/").replace(/\/+$/, "") + "/";
  return (plain.toLowerCase().startsWith(top.toLowerCase()) ? plain.slice(top.length) : plain).replace(/^\.\//, "");
}
const thousands = (n) => Number(n || 0).toLocaleString("en-US");
// the folder's map as last asked for: its graph, and where each file stands on a square of side 1.
// `picked`: the file picked, which stays picked when the map is made again. `facts`: what the
// engine said of it. `asking`: the folder whose map is on its way, so it is not asked for twice.
// `tracing`: the next file picked is where a trace ends. `trace` and `impact`: what was last
// asked of the picked file. `show`: which files stand out: all, touched or changed
// `sign`: the files and links `at` was worked out for. `index`: where each drawn file is in the graph
const noGround = (of = "", asking = "") => ({ folder: of, graph: null, at: [], sign: "", index: new Map(), picked: "", facts: null, asking, tracing: false, trace: null, impact: null, show: "all" });
let ground = noGround();
// folders worked in since their map was made, by a tab that was not on screen then
const movedGround = new Set();
// the map is drawn twice: small in basecamp, and large over the window
const MAP_VIEWS = {
  // `most`: how many of the highest are named. `peaks_drawn`: how many are drawn as peaks; the rest
  // are spots, as a map marks the lesser tops. `lines`: how many lines of height. `rows`: how many
  // files a list under the map names
  small: { svg: "map-chart", count: "map-count", facts: "map-facts", most: 4, major: 48, peaks_drawn: MAP_PEAKS, lines: 7, rows: 5, wide: 260, high: 236 },
  // `major`: how many of the best ranked stand as peaks on the whole map. the rest are dots, and
  // more of them rise as the look comes closer: three hundred peaks at once were a thicket
  large: { svg: "map-large-chart", count: "map-large-count", facts: "map-large-facts", most: 24, major: 70, peaks_drawn: MAP_PEAKS, lines: 9, rows: 12, ranges: true, wide: 1100, high: 640, zoom: { k: 1, x: 0, y: 0 } },
};

// where each file stands. a folder's files are one range, and where a range and a file start
// comes from their names alone, so the ground stays put while the work goes on: a file that
// rises in rank grows where it is, and a new file moves only its neighbours. ranges are pushed
// apart where they would overlap and drawn together where their files use each other, and
// inside a range two files that use each other are drawn together too
function placePeaks(graph) {
  const nodes = graph.nodes;
  const range = (path) => (path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "");
  // a number from a name, the same every time
  const spin = (text, salt) => {
    let h = 2166136261 ^ salt;
    for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 16777619);
    h ^= h >>> 15;
    h = Math.imul(h, 2246822519);
    h ^= h >>> 13;
    return ((h >>> 0) % 100003) / 100003;
  };
  // set a few things apart that stand too close, by pushing each pair to `room` between them
  // the places are kept as plain rows of numbers while they are worked on: every pair is
  // looked at in every round, some millions of looks for three hundred ranges
  const spread = (spots, room, rounds, hold) => {
    const n = spots.length;
    const [xs, ys, mx, my] = [new Float64Array(n), new Float64Array(n), new Float64Array(n), new Float64Array(n)];
    spots.forEach((spot, k) => ([xs[k], ys[k]] = spot));
    for (let round = 0; round < rounds; round++) {
      mx.fill(0);
      my.fill(0);
      for (let a = 0; a < n; a++) {
        for (let b = a + 1; b < n; b++) {
          const dx = xs[b] - xs[a];
          const dy = ys[b] - ys[a];
          const far = Math.sqrt(dx * dx + dy * dy) || 1e-6;
          const pull = hold(a, b, far, room(a, b));
          if (!pull) continue;
          mx[a] += (pull * dx) / far;
          my[a] += (pull * dy) / far;
          mx[b] -= (pull * dx) / far;
          my[b] -= (pull * dy) / far;
        }
      }
      for (let k = 0; k < n; k++) {
        xs[k] += mx[k] - 0.012 * xs[k];
        ys[k] += my[k] - 0.012 * ys[k];
      }
    }
    spots.forEach((spot, k) => ([spot[0], spot[1]] = [xs[k], ys[k]]));
  };
  const ranges = new Map();
  nodes.forEach((node, i) => ranges.set(range(node.path), [...(ranges.get(range(node.path)) || []), i]));
  // in the order of their names, so that a change of rank changes nothing here
  const names = [...ranges.keys()].sort();
  const of = new Map();
  names.forEach((name, k) => ranges.get(name).forEach((i) => of.set(i, k)));
  // how far a range reaches, counted in steps from one file to the next
  const girth = names.map((name) => 0.7 + Math.sqrt(ranges.get(name).length));
  // how many links join two ranges, and the files of one range that use each other. both are
  // kept by number: a pair is looked at millions of times, and a name made for each look took
  // two seconds where every file had a folder of its own
  const many = names.length;
  const ties = new Uint8Array(many * many);
  const kin = new Set();
  for (const [a, b] of graph.edges) {
    if (!of.has(a) || !of.has(b)) continue;
    const [p, q] = [Math.min(of.get(a), of.get(b)), Math.max(of.get(a), of.get(b))];
    if (p !== q) ties[p * many + q] = Math.min(ties[p * many + q] + 1, 8);
    else kin.add(Math.min(a, b) * nodes.length + Math.max(a, b));
  }
  const whole = Math.sqrt(girth.reduce((sum, r) => sum + r * r, 0));
  const centre = names.map((name) => {
    const [far, turn] = [1.4 * whole * Math.sqrt(spin(name, 1)), spin(name, 2) * 6.2832];
    return [far * Math.cos(turn), far * Math.sin(turn)];
  });
  spread(
    centre,
    // a valley's width is kept between two ranges
    (a, b) => girth[a] + girth[b] + 1.6,
    260,
    (a, b, far, room) => (far < room ? -(room - far) * 0.5 : Math.min(far - room, 2) * 0.015 * ties[a * many + b]),
  );
  const at = [];
  names.forEach((name, k) => {
    const files = ranges.get(name);
    const reach = Math.sqrt(files.length);
    // each file on a spot its own path gives it, then set a step apart from its neighbours
    const spots = files.map((i) => {
      const [far, turn] = [reach * Math.sqrt(spin(nodes[i].path, 3)), spin(nodes[i].path, 4) * 6.2832];
      return [far * Math.cos(turn), far * Math.sin(turn)];
    });
    const joined = new Uint8Array(files.length * files.length);
    if (kin.size) {
      for (let a = 0; a < files.length; a++) {
        for (let b = a + 1; b < files.length; b++) joined[a * files.length + b] = kin.has(Math.min(files[a], files[b]) * nodes.length + Math.max(files[a], files[b])) ? 1 : 0;
      }
    }
    const linked = (a, b) => joined[a * files.length + b];
    // drawn together gently, then set apart again: pulled alone, a range's files ended in a heap
    spread(spots, () => 1.15, 40, (a, b, far, room) => (far < room ? -(room - far) * 0.5 : linked(a, b) ? Math.min(far - room, 1.5) * 0.006 : 0));
    spread(spots, () => 1.15, 30, (a, b, far, room) => (far < room ? -(room - far) * 0.5 : 0));
    files.forEach((i, order) => (at[i] = { x: centre[k][0] + spots[order][0], y: centre[k][1] + spots[order][1] }));
  });
  // into the frame, whatever shape the ground took
  const [xs, ys] = [at.map((spot) => spot.x), at.map((spot) => spot.y)];
  const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  return at.map((spot) => ({ x: x1 > x0 ? (spot.x - x0) / (x1 - x0) : 0.5, y: y1 > y0 ? (spot.y - y0) / (y1 - y0) : 0.5 }));
}

// the lines of equal height: every file is a hill as wide and as high as its rank, the hills
// are summed, and a line is drawn where the sum crosses each level. low levels stand closer
// together than high ones, so a small file still has a ring of its own
function contourPaths(spot, tall, reach, wide, high, most) {
  const cell = wide > 600 ? 5 : 4;
  const [cols, rows] = [Math.ceil(wide / cell) + 1, Math.ceil(high / cell) + 1];
  const field = new Float32Array(cols * rows);
  spot.forEach(([x, y], i) => {
    const spread = reach[i];
    const reach3 = spread * 3;
    const [c0, c1] = [Math.max(0, Math.floor((x - reach3) / cell)), Math.min(cols - 1, Math.ceil((x + reach3) / cell))];
    const [r0, r1] = [Math.max(0, Math.floor((y - reach3) / cell)), Math.min(rows - 1, Math.ceil((y + reach3) / cell))];
    for (let r = r0; r <= r1; r++) {
      for (let c = c0; c <= c1; c++) {
        const [dx, dy] = [c * cell - x, r * cell - y];
        field[r * cols + c] += (0.25 + tall[i]) * Math.exp(-(dx * dx + dy * dy) / (2 * spread * spread));
      }
    }
  });
  let top = 0;
  for (const value of field) if (value > top) top = value;
  if (!top) return [];
  const lines = [];
  // from a twentieth of the top to nine tenths of it, each level the same times the last
  const rise = 18 ** (1 / Math.max(most - 1, 1));
  for (let k = 0; k < most; k++) {
    const level = top * 0.05 * rise ** k;
    if (level >= top) break;
    let d = "";
    const line = (p, q) => (d += `M${p[0].toFixed(1)} ${p[1].toFixed(1)}L${q[0].toFixed(1)} ${q[1].toFixed(1)}`);
    for (let r = 0; r < rows - 1; r++) {
      for (let c = 0; c < cols - 1; c++) {
        // the four corners of the cell, from the top left round by the right
        const [a, b, e, f] = [field[r * cols + c], field[r * cols + c + 1], field[(r + 1) * cols + c + 1], field[(r + 1) * cols + c]];
        const code = (a >= level ? 8 : 0) | (b >= level ? 4 : 0) | (e >= level ? 2 : 0) | (f >= level ? 1 : 0);
        if (code === 0 || code === 15) continue;
        const [x, y] = [c * cell, r * cell];
        const cross = (from, to) => (level - from) / (to - from);
        const up = () => [x + cell * cross(a, b), y];
        const right = () => [x + cell, y + cell * cross(b, e)];
        const down = () => [x + cell * cross(f, e), y + cell];
        const left = () => [x, y + cell * cross(a, f)];
        if (code === 1 || code === 14) line(left(), down());
        else if (code === 2 || code === 13) line(down(), right());
        else if (code === 3 || code === 12) line(left(), right());
        else if (code === 4 || code === 11) line(up(), right());
        else if (code === 6 || code === 9) line(up(), down());
        else if (code === 7 || code === 8) line(left(), up());
        else if (code === 5) (line(left(), up()), line(down(), right()));
        else (line(left(), down()), line(up(), right()));
      }
    }
    // every fourth line is drawn heavier, as a map's index lines are
    if (d) lines.push([d, k % 4 === 3]);
  }
  return lines;
}

// on the large map each range carries its folder's name under it, as a map names its ranges
function nameRanges(view, layer) {
  const ranges = new Map();
  ground.graph.nodes.forEach((node, i) => {
    const name = node.path.includes("/") ? node.path.slice(0, node.path.lastIndexOf("/")) : "";
    ranges.set(name, [...(ranges.get(name) || []), i]);
  });
  for (const [name, files] of ranges) {
    // a range of a file or two is named by its files
    if (!name || files.length < 3) continue;
    const x = files.reduce((sum, i) => sum + view.spot[i][0], 0) / files.length;
    const low = Math.max(...files.map((i) => view.spot[i][1]));
    const text = shape("text", { class: "range", x: x.toFixed(1), y: Math.min(low + 22, view.high - 6).toFixed(1), "text-anchor": "middle" });
    text.textContent = name;
    layer.append(text);
    // where it stands and how many letters it has: a file's name keeps clear of it
    view.rangeNames.push([x, Math.min(low + 22, view.high - 6), name.length]);
  }
}

// where a file stands among the drawn ones, or -1: a file past the ones drawn has facts and no peak
const peakOf = (path) => (ground.graph && path ? (ground.index.get(path) ?? -1) : -1);
const pickedPeak = () => peakOf(ground.picked);
const mapShown = (view) => !!$(view.svg).getClientRects().length;
const shownViews = () => Object.values(MAP_VIEWS).filter(mapShown);

function drawMap(view) {
  const svg = $(view.svg);
  svg.replaceChildren();
  const graph = ground.graph;
  if (!graph) return;
  const [wide, high] = [view.wide, view.high];
  svg.setAttribute("viewBox", `0 0 ${wide} ${high}`);
  const nodes = graph.nodes;
  const top = nodes[0]?.rank || 1;
  view.tall = nodes.map((node) => Math.sqrt(node.rank / top));
  // a hill is as wide as the room a file has on this ground, and wider the higher it stands
  const room = Math.sqrt((wide * high) / Math.max(nodes.length, 16)) * 0.42;
  const reach = view.tall.map((tall) => room * (0.8 + 1.5 * tall));
  // the ground is fitted to the frame so that no hill's lines run off its edge: a hill ends
  // three widths out, so each file keeps that much clear of every side
  const fit = (most, spare, where) => {
    let [from, span] = [spare, most - 2 * spare];
    for (let round = 0; round < 4; round++) {
      const short = Math.max(0, ...ground.at.map((p, i) => 3 * reach[i] - (from + where(p) * span)));
      const over = Math.max(0, ...ground.at.map((p, i) => from + where(p) * span + 3 * reach[i] - most));
      from += short;
      span = Math.max(most * 0.3, span - short - over);
    }
    return [from, span];
  };
  const [left, across] = fit(wide, wide > 600 ? 40 : 10, (p) => p.x);
  const [top0, down] = fit(high, wide > 600 ? 24 : 10, (p) => p.y);
  view.spot = ground.at.map((p) => [left + p.x * across, top0 + p.y * down]);
  // everything stands in one scene, which a wheel and a drag move on the large map
  view.scene = shape("g");
  svg.append(view.scene);
  for (const [d, index] of contourPaths(view.spot, view.tall, reach, wide, high, view.lines)) view.scene.append(shape("path", { class: index ? "contour index" : "contour", d }));
  view.trails = shape("g");
  view.scene.append(view.trails);
  view.peaks = [];
  view.rangeNames = [];
  if (view.ranges) nameRanges(view, view.scene);
  // the lowest first, so that a high peak is drawn over its foothills
  for (let i = nodes.length - 1; i >= 0; i--) {
    const [x, y] = view.spot[i];
    if (i >= view.peaks_drawn) {
      view.scene.append(shape("circle", { class: "spot", cx: x.toFixed(1), cy: y.toFixed(1), r: 0.9 }));
      continue;
    }
    const size = (wide > 600 ? 4 : 3) + (wide > 600 ? 7 : 5) * view.tall[i];
    // three hundred peaks are no Tab stops: with the keys a file is found in the box over the
    // map or picked from the lists beside it
    const peak = shape("g", { class: "peak", tabindex: "-1", role: "button", "aria-pressed": "false", "data-path": nodes[i].path, "aria-label": `${nodes[i].path}, used by ${nodes[i].used_by}` });
    // where it stands, for the rule that keeps its size on the screen: it is made smaller about
    // this spot, where its lines end and its ring is drawn, and not about a corner of its box
    peak.style.setProperty("--x", `${x.toFixed(1)}px`);
    peak.style.setProperty("--y", `${y.toFixed(1)}px`);
    const foot = `${(y + 0.6 * size).toFixed(1)}`;
    peak.append(
      shape("circle", { class: "hit", cx: x.toFixed(1), cy: y.toFixed(1), r: Math.max(8, size + 3).toFixed(1) }),
      // what a lesser file is drawn as while it is not a peak
      shape("circle", { class: "dot", cx: x.toFixed(1), cy: y.toFixed(1), r: 1.4 }),
      shape("path", { class: "face", d: `M${x.toFixed(1)} ${(y - size).toFixed(1)}L${(x - 0.9 * size).toFixed(1)} ${foot}H${(x + 0.25 * size).toFixed(1)}Z` }),
      shape("path", { class: "face shade", d: `M${x.toFixed(1)} ${(y - size).toFixed(1)}L${(x + 0.9 * size).toFixed(1)} ${foot}H${(x + 0.25 * size).toFixed(1)}Z` }),
    );
    // with nothing picked the pointer shows a file's links. with a file picked they stay that
    // file's, and the pointer only says which file it is on, here and in the lists
    peak.onmouseenter = () => (ground.picked ? pointAt(nodes[i].path) : showPeak(view, i));
    // a file may have been picked or let go while the pointer was here: the ring goes either way
    peak.onmouseleave = () => {
      pointAt("");
      if (!ground.picked) showPeak(view, pickedPeak());
    };
    peak.onfocus = peak.onmouseenter;
    peak.onblur = peak.onmouseleave;
    peak.onclick = () => pickFile(nodes[i].path, true);
    peak.onkeydown = (event) => {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      pickFile(nodes[i].path, true);
    };
    view.scene.append(peak);
    view.peaks[i] = peak;
  }
  view.here = shape("g");
  view.names = shape("g");
  // the ring and the name of the file the pointer is on, in a list or on the map
  view.pointer = shape("g");
  view.scene.append(view.here, view.names, view.pointer);
  view.pressed = -1;
  const dropped = graph.cut + graph.left_out;
  // how many of the map's files are drawn, and how many the map itself left out
  const drawn = nodes.length < graph.files ? `${thousands(nodes.length)} of ${thousands(graph.files)}` : dropped ? `${thousands(graph.files)} files` : "";
  const count = [drawn, dropped ? `${thousands(dropped)} cut` : ""].filter(Boolean).join(" · ");
  $(view.count).textContent = count;
  $(view.count).title = dropped ? `The map keeps the ${thousands(graph.limit)} best ranked files. ${thousands(dropped)} below them were cut.` : count ? "The highest ranked files are drawn" : "";
  svg.setAttribute("aria-label", `Code map: ${thousands(graph.files)} files, the most used drawn highest`);
  moveScene(view);
  lightMap(view);
  showPeak(view, pickedPeak());
  showFacts(view);
}

// the names on the map: of the peak shown and the files it is joined to, then of the highest
// peaks, each only where it does not run over one already written. a name keeps its size on the
// screen however far the map is zoomed in, so the closer the look, the more files are named
function nameMap(view, shown, near) {
  const nodes = ground.graph.nodes;
  view.names.replaceChildren();
  const k = view.zoom?.k || 1;
  const taken = [];
  view.named = new Set();
  // the letters are wider on the large map, where they are larger
  const letter = view.zoom ? 7.3 : 6.1;
  const over = (box) => taken.some((other) => box[0] < other[2] && other[0] < box[2] && box[1] < other[3] && other[1] < box[3]);
  const sizeOf = (i) => (view.zoom ? 4 + 7 * view.tall[i] : 3 + 5 * view.tall[i]) / (view.zoom ? k ** 0.6 : 1);
  // two files of one name, as `src/climb.rs` and `tests/climb.rs`, are told apart by their folder
  let twice = new Set();
  const called = (i) => {
    const path = nodes[i].path;
    return twice.has(fileName(path)) ? path.split("/").slice(-2).join("/") : fileName(path);
  };
  const tell = (files) => {
    const met = new Set();
    twice = new Set(files.map((i) => fileName(nodes[i].path)).filter((name) => met.size === met.add(name).size));
  };
  // a name stands to the right of its peak, or to its left, over it or under it: the first of
  // those places where it runs over no other name and no peak that is shown. `must`: it is
  // written all the same where none is free, as the picked file's own name is. `kept`: it is one
  // of the map's names, which later ones keep clear of; the pointer's name is not
  const write = (i, on, { must = false, kept = true, layer = view.names } = {}) => {
    const [x, y] = view.spot[i];
    const name = called(i);
    const size = sizeOf(i);
    const [wide, high, gap] = [(name.length * letter + 3) / k, 13 / k, 3 / k];
    const places = [
      [x + size + gap, y - 9 / k, "start", x + size + gap],
      [x - size - gap - wide, y - 9 / k, "end", x - size - gap],
      [x - wide / 2, y - size - gap - high, "middle", x],
      [x - wide / 2, y + 0.6 * size + gap, "middle", x],
    ];
    const inside = (box) => box[0] >= 2 && box[2] <= view.wide - 2 && box[1] >= 2 && box[3] <= view.high - 2;
    const boxes = places.map(([left, top]) => [left, top, left + wide, top + high]);
    let at = boxes.findIndex((box) => inside(box) && !over(box));
    if (at < 0 && must) at = Math.max(0, boxes.findIndex(inside));
    if (at < 0) return false;
    const [, top, anchor, from] = places[at];
    const text = shape("text", { x: from.toFixed(1), y: (top + 10 / k).toFixed(1), "text-anchor": anchor });
    if (on) text.setAttribute("class", "on");
    text.textContent = name;
    layer.append(text);
    if (kept) {
      taken.push(boxes[at]);
      view.named.add(i);
    }
    return true;
  };
  // the pointer's name is placed as the map's own are, clear of them and inside the frame
  view.point = (i) => write(i, true, { kept: false, layer: view.pointer });
  // a folder's name under its range is spaced wide, and is no place for a file's name
  for (const [x, y, letters] of view.rangeNames || []) taken.push([x - (letters * 4.4) / k, y - 10 / k, x + (letters * 4.4) / k, y + 3 / k]);
  // the file shown is named once: a trace counts it among its own steps
  const joined = [...near].filter((i) => i !== shown && view.peaks[i]).sort((a, b) => a - b);
  const linked = joined.slice(0, view.most > 10 ? 14 : 3);
  // every peak that is shown keeps its own ground clear of names, named or not
  for (const i of shown >= 0 ? [shown, ...joined] : joined) {
    if (!view.peaks[i]) continue;
    const [x, y] = view.spot[i];
    const size = sizeOf(i);
    taken.push([x - 0.9 * size, y - size, x + 0.9 * size, y + 0.6 * size]);
  }
  if (shown >= 0 || near.size) {
    tell(shown >= 0 && view.peaks[shown] ? [shown, ...linked] : linked);
    if (shown >= 0 && view.peaks[shown]) write(shown, true, { must: true });
    for (const i of linked) write(i, true);
    // with a file shown the names on the map are its own and its links': the rest would only
    // stand between them
    return;
  }
  const most = Math.min(nodes.length, Math.round((view.most ?? 0) * k * k));
  // where only some files stand out, the names are theirs
  const out = standingOut();
  const best = [];
  for (let i = 0; i < most; i++) if (view.peaks[i] && out(nodes[i].path)) best.push(i);
  tell(best);
  for (const i of best) write(i, false);
}

// which files stand out on the map: all of them, the ones the agent read or changed in this
// conversation, or the ones changed since it began
// a file changed since the conversation began, as the list of changed files spells it: while a
// turn runs that list holds paths as the agent wrote them, backslashes and all
const changedAs = (path) => [...all.files].find((file) => mapPath(file) === path);
// asked once for a pass over the peaks: the changed files are spelled as the map spells them
// once, not once for every peak
function standingOut() {
  if (ground.show === "touched") return (path) => camp.lit.has(path);
  if (ground.show !== "changed") return () => true;
  const changed = new Set([...all.files].map(mapPath));
  return (path) => changed.has(path);
}

// one peak shown: trails to the files it uses and the files that use it. with a trace on the
// map its chain is drawn instead, and with a reach, the files a change can get to, step by step
function showPeak(view, i) {
  const graph = ground.graph;
  if (!graph || !view.peaks) return;
  view.trails.replaceChildren();
  // what the pointer ringed belongs to the marks as they were
  view.pointer?.replaceChildren();
  const near = new Set();
  const line = (from, to, cls) => view.peaks[from] && view.peaks[to] && view.trails.append(shape("path", { class: cls, d: `M${view.spot[from][0].toFixed(1)} ${view.spot[from][1].toFixed(1)}L${view.spot[to][0].toFixed(1)} ${view.spot[to][1].toFixed(1)}` }));
  // how many steps away a change reaches each file, where a reach is on the map
  const step = new Map();
  const hovering = i >= 0 && i !== pickedPeak();
  if (ground.trace && !hovering) {
    // a file of the chain that is not drawn, as one past the picture's 300, leaves no gap: the
    // line goes on to the next that is, broken to say a step is not shown
    let [last, passed] = [-1, false];
    for (const hop of ground.trace.hops.map(peakOf)) {
      if (!view.peaks[hop]) {
        passed = true;
        continue;
      }
      near.add(hop);
      if (last >= 0) line(last, hop, passed ? "trail way over" : "trail way");
      [last, passed] = [hop, false];
    }
  } else if (ground.impact && !hovering) {
    // the files a change gets to are told by their colour: a line to each of sixty hid the map
    ground.impact.rings.forEach((ring, at) => ring.forEach((path) => peakOf(path) >= 0 && step.set(peakOf(path), at + 1)));
    for (const j of step.keys()) near.add(j);
  } else if (i >= 0) {
    for (const [a, b, kind] of graph.edges) {
      if (a !== i && b !== i) continue;
      const j = a === i ? b : a;
      near.add(j);
      // which way the link goes is its colour, as in the lists beside the map: out to a file
      // this one uses, in from a file that uses it. one inferred from a name alone is broken
      line(i, j, `trail ${a === i ? "out" : "in"}${kind === 0 ? " guess" : ""}`);
    }
  }
  // a reach colours the files it gets to. the places the agent was give the colour up for it,
  // and the key under the large map says what it now means
  const reaching = step.size > 0;
  $(view.svg).classList.toggle("reaching", reaching);
  // the ground steps back while a file's links, a trace or a reach is read on it
  $(view.svg).classList.toggle("showing", i >= 0 || reaching);
  if (view === MAP_VIEWS.large) {
    // the key says what is on the map now: the marks, the two ways a link goes, or a reach
    const links = !reaching && i >= 0 && view.trails.querySelector(".trail.in, .trail.out") !== null;
    const way = !reaching && view.trails.querySelector(".trail.way") !== null;
    $("map-key").hidden = reaching || links || way;
    $("map-key-links").hidden = !links;
    $("map-key-trace").hidden = !way;
    $("map-key-reach").hidden = !reaching;
  }
  const out = standingOut();
  // how many of the best ranked stand as peaks at this nearness
  const major = view.major ? Math.round(view.major * (view.zoom?.k || 1) ** 2) : Infinity;
  view.majorNow = major;
  view.peaks.forEach((peak, at) => {
    if (!peak) return;
    peak.classList.toggle("minor", at >= major && at !== i && !near.has(at));
    peak.classList.toggle("on", at === i);
    peak.classList.toggle("near", near.has(at));
    peak.classList.toggle("off", i >= 0 && at !== i && !near.has(at));
    peak.classList.toggle("high", i < 0 && at < view.most);
    peak.classList.toggle("faint", !out(graph.nodes[at].path));
    for (const ring of [1, 2, 3, 4]) peak.classList.toggle(`step${ring}`, step.get(at) === ring);
  });
  // which peak is the picked one, said for a screen reader too
  const pressed = pickedPeak();
  if (view.pressed !== pressed) {
    view.peaks[view.pressed]?.setAttribute("aria-pressed", "false");
    view.peaks[pressed]?.setAttribute("aria-pressed", "true");
    view.pressed = pressed;
  }
  // kept for a closer look, which writes the names anew and changes nothing else
  [view.shown, view.near] = [i, near];
  nameMap(view, i, near);
}
function showPeaks() {
  for (const view of shownViews()) showPeak(view, pickedPeak());
}

// the files the agent read or changed are lit, and a flag stands on the one it is in
function lightMap(view) {
  if (!ground.graph || !view.peaks) return;
  view.here.replaceChildren();
  const out = standingOut();
  view.peaks.forEach((peak, i) => {
    if (!peak) return;
    const path = ground.graph.nodes[i].path;
    peak.classList.toggle("lit", camp.lit.has(path));
    peak.classList.toggle("faint", !out(path));
    if (path !== camp.at) return;
    const [x, y] = view.spot[i];
    const size = 3 + 5 * view.tall[i];
    view.here.append(shape("use", { class: "here", href: "#i-flag", x: (x - 2.4).toFixed(1), y: (y - size - 11).toFixed(1), width: 12, height: 12 }));
  });
}
function lightMaps() {
  for (const view of shownViews()) {
    lightMap(view);
    // with no file picked the facts say where the agent is, and that has just changed
    if (!ground.picked) showFacts(view);
  }
}

// ------------------------------------------------------------ what the map says of a file

// a file picked: on the map, and asked of the engine. picked again it is let go. while a trace
// waits for its end, the file picked is that end
async function pickFile(path, toggle = false) {
  if (!ground.graph) return;
  if (ground.tracing && ground.picked && path !== ground.picked) return traceTo(path);
  ground.tracing = false;
  ground.trace = null;
  ground.impact = null;
  ground.picked = toggle && ground.picked === path ? "" : path;
  ground.facts = null;
  showPeaks();
  showAllFacts();
  await askFacts();
}
// what the engine holds on the picked file. asked again when the map is made again, and then a
// trace or a reach on the map stays where it is
async function askFacts() {
  const on = ground;
  const asked = on.picked;
  if (!asked) return;
  // the last asking is the one whose answer counts
  const mine = (on.wanted = {});
  let facts;
  try {
    facts = { ...(await invoke("code_map_file", { workspace: on.folder, path: asked })) };
  } catch (problem) {
    facts = { problem: String(problem) };
  }
  // an answer for a file that is no longer the one picked is nobody's
  if (ground !== on || on.wanted !== mine || on.picked !== asked) return;
  // the engine spells the path as the map does. the agent may have written it in other capitals,
  // and the file picked is then the map's
  if (facts.path && facts.path !== asked) on.picked = facts.path;
  on.facts = { ...facts, path: on.picked };
  showPeaks();
  showAllFacts();
}

// the chain of links from the picked file to another, drawn on the map and listed beside it
// `again`: the map was made again, and the trace on it stays drawn until the new one is here
async function traceTo(path, again = false) {
  const on = ground;
  const from = on.picked;
  const mine = again && on.trace ? { ...on.trace } : { from, to: path, hops: [], way: "", asking: true };
  on.tracing = false;
  on.impact = null;
  on.trace = mine;
  showPeaks();
  showAllFacts();
  let found;
  try {
    const said = await invoke("code_map_trace", { workspace: on.folder, from, to: path });
    found = { hops: said.hops || [], way: said.way || "" };
  } catch (problem) {
    found = { hops: [], way: "", problem: String(problem) };
  }
  // only the trace still asked for takes its answer: one given up since, or asked for anew, or
  // of a folder the window has left, is not it
  if (ground !== on || on.trace !== mine) return;
  on.trace = { from, to: path, ...found };
  showPeaks();
  showAllFacts();
}

// how far a change to the picked file reaches: the files that use it, the files that use
// those, and so on
async function reachOf(again = false) {
  const on = ground;
  const path = on.picked;
  if (!path) return;
  const mine = again && on.impact ? { ...on.impact } : { path, rings: [], counts: [], all: 0, asking: true };
  on.tracing = false;
  on.trace = null;
  on.impact = mine;
  showPeaks();
  showAllFacts();
  let found;
  try {
    const said = await invoke("code_map_impact", { workspace: on.folder, path });
    // `counts`: how many files each ring holds. the rings themselves name no more than sixty
    found = { rings: said.rings || [], counts: said.counts || [], all: said.all || 0 };
  } catch (problem) {
    found = { rings: [], counts: [], all: 0, problem: String(problem) };
  }
  if (ground !== on || on.impact !== mine) return;
  on.impact = { path, ...found };
  showPeaks();
  showAllFacts();
}

// a file put into the message as the person would type it, and the large map out of the way
function fileToMessage(words) {
  const box = $("message");
  box.value = box.value.trim() ? `${box.value.replace(/\s+$/, "")} ${words}` : words;
  closeMapLarge();
  box.focus();
}

// the file the pointer is on, in a list or on the map: ringed on the map, named there if it has
// no name yet, and its row in the lists marked
function pointAt(path) {
  for (const row of document.querySelectorAll(".map-row.point")) row.classList.remove("point");
  for (const view of shownViews()) {
    if (!view.pointer) continue;
    view.pointer.replaceChildren();
    const i = peakOf(path);
    if (i < 0 || !view.peaks?.[i]) continue;
    const [x, y] = view.spot[i];
    const k = view.zoom?.k || 1;
    view.pointer.append(shape("circle", { class: "ring", cx: x.toFixed(1), cy: (y - 1 / k).toFixed(1), r: (12 / k).toFixed(1) }));
    // named here only if the map has not named it, and where the name runs over no other
    if (!view.named?.has(i)) view.point?.(i);
  }
  if (!path) return;
  for (const row of document.querySelectorAll(".map-row")) if (row.dataset.path === path) row.classList.add("point");
}

// a row of a list: a file by its name, what goes with it beside it, and a click picks it
// a file the map does not hold, as one git's history names that is no source file, is named
// and cannot be gone to
function fileRow(path, beside, mapped = true) {
  const row = el(mapped ? "button" : "div", mapped ? "map-row" : "map-row plain");
  if (mapped) row.type = "button";
  row.title = mapped ? path : `${path}: not on the map`;
  row.dataset.path = path;
  // the file's own name first, then the folder it is in: two files of one name are told apart
  const at = path.lastIndexOf("/");
  row.append(el("span", "path", fileName(path)), el("span", "in", at > 0 ? path.slice(0, at) : ""), el("span", "with", beside || ""));
  if (!mapped) return row;
  row.onclick = () => pickFile(path);
  row.onmouseenter = () => pointAt(path);
  row.onmouseleave = () => pointAt("");
  row.onfocus = row.onmouseenter;
  row.onblur = row.onmouseleave;
  return row;
}

// what stands beside or under a map: with nothing picked, the files the code leans on most.
// with a file picked, what the engine says of it, and what can be done with it
function showFacts(view) {
  const box = $(view.facts);
  // the list is written anew each time. the button the keyboard was on is found again in it,
  // and where it is gone, the first thing to press stands in for it
  const held = box.contains(document.activeElement) ? document.activeElement : null;
  const same = (one) => one.className === held.className && (one.dataset.path ?? one.textContent) === (held.dataset.path ?? held.textContent);
  writeFacts(view, box);
  if (!held) return;
  // one that can be seen: a page that shows the map alone hides what it has no use for
  const pressable = [...box.querySelectorAll("button")].filter((one) => one.getClientRects().length);
  (pressable.find(same) || pressable[0])?.focus();
}
function writeFacts(view, box) {
  box.replaceChildren();
  const graph = ground.graph;
  if (!graph) return;
  // `way`: the colour of the links the list is of, as they are drawn on the map
  const head = (words, count, way = "") => {
    const line = el("h3", way, words);
    if (count !== undefined) line.append(el("span", "count", thousands(count)));
    box.append(line);
  };
  const list = (rows, more) => {
    const holder = el("div", "map-rows");
    holder.append(...rows.slice(0, view.rows));
    if (more > view.rows) holder.append(el("p", "more", `and ${thousands(more - view.rows)} more`));
    box.append(holder);
  };
  if (!ground.picked) {
    // where the agent is, as a file to go to
    if (camp.at) {
      head("The agent is in");
      list([fileRow(camp.at, "")], 0);
    }
    // the files most others use, each with how many. the map's own order is by rank, which is
    // not the same count: of two with as many users the better ranked is first
    head("Most used");
    list(
      [...graph.nodes]
        .sort((a, b) => b.used_by - a.used_by)
        .slice(0, view.rows)
        .map((node) => fileRow(node.path, `${thousands(node.used_by)} use it`)),
      0,
    );
    return;
  }
  const path = ground.picked;
  const node = graph.nodes[peakOf(path)];
  const facts = ground.facts?.path === path ? ground.facts : null;
  box.append(el("p", "map-file", path));
  if (facts?.problem) return void box.append(el("p", "problem", facts.problem));
  // one line of what it is: its language, where it stands among the files, whether it just changed
  const said = [facts?.lang, facts?.place ? `rank ${thousands(facts.place)} of ${thousands(facts.files)}` : "", (facts?.recent ?? node?.recent) ? "changed today" : ""].filter(Boolean);
  if (said.length) box.append(el("p", "map-said", said.join(" · ")));
  // what can be done with it
  const acts = el("div", "map-acts");
  const act = (words, title, run) => {
    const button = el("button", "map-act", words);
    button.type = "button";
    button.title = title;
    button.onclick = run;
    acts.append(button);
    return button;
  };
  act("Add to chat", "Put this file's path into your message", () => fileToMessage(path));
  act("Ask", "Start a question about this file. Nothing is sent until you send it", () => fileToMessage(`What does ${path} do, what uses it, and what would a change to it reach? Do not change anything.`));
  const changed = changedAs(path);
  if (changed !== undefined) act("Diff", "What changed in it since this conversation began", () => (closeMapLarge(), showDiff(changed)));
  if (view.zoom) {
    // a trace is begun again from the one on the map, and given up while it waits for its end.
    // a reach is given up by the button that asked for it
    act("Trace", "The chain of links from this file to another", () => {
      ground.tracing = !ground.tracing;
      ground.trace = null;
      ground.impact = null;
      showPeaks();
      showAllFacts();
    }).setAttribute("aria-pressed", String(ground.tracing || !!ground.trace));
    act("Reach", "How far a change to this file can reach", () => (ground.impact ? stepBackOnMap() : reachOf())).setAttribute("aria-pressed", String(!!ground.impact));
  }
  box.append(acts);
  if (ground.tracing) return void box.append(el("p", "map-hint", "Pick the file to trace to"));
  if (ground.trace) {
    const trace = ground.trace;
    head(`To ${fileName(trace.to)}`);
    if (trace.asking) return;
    if (trace.problem) return void box.append(el("p", "problem", trace.problem));
    if (!trace.hops.length) return void box.append(el("p", "map-hint", "No chain of links joins them"));
    // each file of the chain, and how it is joined to the one before it
    const joins = trace.way === "used_by" ? "used by" : "uses";
    list(trace.hops.map((hop, at) => fileRow(hop, at ? joins : "")), 0);
    return;
  }
  if (ground.impact) {
    const impact = ground.impact;
    // no number before the engine has given one
    head("A change here reaches", impact.asking || impact.problem ? undefined : impact.all);
    if (impact.asking) return;
    if (impact.problem) return void box.append(el("p", "problem", impact.problem));
    if (!impact.rings.length) return void box.append(el("p", "map-hint", "No other file uses it"));
    impact.rings.forEach((ring, at) => {
      // a ring names sixty files at most. the count is of all that are in it
      const count = impact.counts?.[at] ?? ring.length;
      head(at ? `${at + 1} steps away` : "The files that use it", count);
      list(ring.map((file) => fileRow(file, "")), count);
    });
    box.append(el("p", "map-hint", "As far as the map sees: a use it cannot read is not here"));
    return;
  }
  if (!facts) {
    // what the map itself knows, until the engine has answered
    if (node) box.append(el("p", "map-said", `Used by ${thousands(node.used_by)} · uses ${thousands(node.uses)}`));
    return;
  }
  const names = (taken) => (taken || []).slice(0, 3).join(", ");
  head("Used by", facts.used_by_count, "in");
  if (facts.reach > facts.used_by_count) box.lastChild.append(el("span", "through", `${thousands(facts.reach)} in all`));
  list((facts.used_by || []).map((other) => fileRow(other.path, names(other.names))), facts.used_by_count);
  head("Uses", facts.uses_count, "out");
  list((facts.uses || []).map((other) => fileRow(other.path, names(other.names))), facts.uses_count);
  if (facts.changes_with?.length) {
    head("Changes with");
    list(facts.changes_with.map((other) => fileRow(other.path, `${thousands(other.times)}×`, other.mapped !== false)), 0);
  }
  if (facts.defines?.length) {
    // the engine names forty at most, and says how many there are
    const count = facts.defines_count ?? facts.defines.length;
    head("Defines", count);
    const holder = el("div", "map-defs");
    for (const def of facts.defines.slice(0, view.rows * 2)) {
      const chip = el("span", "def", def.name);
      chip.title = `${def.name}: ${def.kind}, line ${def.line}`;
      holder.append(chip);
    }
    if (count > view.rows * 2) holder.append(el("span", "more", `and ${thousands(count - view.rows * 2)} more`));
    box.append(holder);
  }
}
function showAllFacts() {
  for (const view of shownViews()) showFacts(view);
}

function mapNone(words) {
  $("map-none").textContent = words;
  $("map-none").hidden = false;
  $("map-shown").hidden = true;
}

// the map of the folder on screen, asked of the engine. `again` asks anew for a folder already
// drawn, after work that may have moved the ground
async function loadMap(again = false) {
  if (!folder) {
    closeMapLarge();
    ground = noGround();
    return mapNone("Open a folder to map it");
  }
  // a tab that was not on screen worked in this folder since its map was made
  if (movedGround.delete(folder)) again = true;
  if (ground.folder === folder && ground.graph && !again) {
    $("map-none").hidden = true;
    $("map-shown").hidden = false;
    return drawMap(MAP_VIEWS.small);
  }
  // this folder's map is on its way. another folder's being on its way holds nothing up: the
  // window moved on, and the panel stood at "Mapping" for good
  if (ground.asking === folder) return;
  const asked = folder;
  if (ground.folder !== asked) {
    // the large map is of the folder that was left: it does not stay open over another's
    closeMapLarge();
    ground = noGround(asked, asked);
    mapNone("Mapping");
  } else ground.asking = asked;
  try {
    const graph = await invoke("code_map", { workspace: asked });
    // an answer that came after the window moved on belongs to the folder it left
    if (folder !== asked) return;
    if (!graph?.nodes?.length) {
      closeMapLarge();
      ground.graph = null;
      return mapNone("No source files here that the map reads");
    }
    ground.graph = graph;
    ground.index = new Map(graph.nodes.map((node, i) => [node.path, i]));
    // the same files joined the same way stand where they stood: nothing is worked out again
    const sign = graph.nodes.map((node) => node.path).join("\n") + "\n\n" + graph.edges.map(([a, b]) => a * MAP_PEAKS + b).join(",");
    if (sign !== ground.sign) [ground.sign, ground.at] = [sign, placePeaks(graph)];
    $("map-none").hidden = true;
    $("map-shown").hidden = false;
    for (const view of shownViews()) drawMap(view);
    // what was asked of the picked file is of the map as it was: asked again of the new one,
    // and a trace or a reach on the map stays drawn meanwhile
    if (ground.picked) {
      askFacts();
      if (ground.trace && !ground.trace.asking) traceTo(ground.trace.to, true);
      if (ground.impact && !ground.impact.asking) reachOf(true);
    }
  } catch (problem) {
    if (folder !== asked) return;
    closeMapLarge();
    // the map that was drawn is not shown as if it were this answer: the next look asks again
    ground.graph = null;
    for (const view of Object.values(MAP_VIEWS)) {
      $(view.svg).replaceChildren();
      $(view.facts).replaceChildren();
    }
    mapNone(String(problem));
  } finally {
    // only the folder that was asked for ends its own asking
    if (ground.asking === asked) ground.asking = "";
  }
}

// ------------------------------------------------------------ the large map: a closer look

// the scene as the wheel and a drag have left it, and the names written anew for that nearness
function moveScene(view) {
  if (!view.zoom || !view.scene) return;
  const { k, x, y } = view.zoom;
  view.scene.setAttribute("transform", `translate(${x.toFixed(2)} ${y.toFixed(2)}) scale(${k.toFixed(4)})`);
  $(view.svg).style.setProperty("--near", String(k));
  // a peak grows a little with a closer look, not as fast as the ground under it
  $(view.svg).style.setProperty("--grow", String(k ** 0.6));
}
function zoomMap(view, k, px, py) {
  const zoom = view.zoom;
  const next = Math.min(6, Math.max(1, k));
  // the point under the pointer stays under it
  zoom.x = px - ((px - zoom.x) / zoom.k) * next;
  zoom.y = py - ((py - zoom.y) / zoom.k) * next;
  zoom.k = next;
  holdScene(view, true);
}
// the ground never leaves the frame: zoomed all the way out it fills it. `closer`: the look came
// closer or went further, and the names are written for it. a move leaves every name where it is
function holdScene(view, closer) {
  const zoom = view.zoom;
  zoom.x = Math.min(0, Math.max(view.wide * (1 - zoom.k), zoom.x));
  zoom.y = Math.min(0, Math.max(view.high * (1 - zoom.k), zoom.y));
  moveScene(view);
  if (!closer || !view.names || !ground.graph) return;
  // more of the lesser files rise as peaks: the marks are gone over again only when their number changes
  if (view.major && Math.round(view.major * zoom.k ** 2) !== view.majorNow) showPeak(view, view.shown ?? pickedPeak());
  else nameMap(view, view.shown ?? -1, view.near ?? new Set());
}
function fitMap() {
  const view = MAP_VIEWS.large;
  Object.assign(view.zoom, { k: 1, x: 0, y: 0 });
  holdScene(view, true);
}
// a place on the screen as a place on the map's own sheet. asked of the drawing itself: after the
// window changed size the sheet no longer fills its box, and a sum from the box's sides was off
function sheetPoint(view, event) {
  const svg = $(view.svg);
  const turned = svg.getScreenCTM?.();
  if (turned) {
    const point = new DOMPoint(event.clientX, event.clientY).matrixTransform(turned.inverse());
    return [point.x, point.y];
  }
  const box = svg.getBoundingClientRect();
  return [((event.clientX - box.left) * view.wide) / box.width, ((event.clientY - box.top) * view.high) / box.height];
}
$("map-large-chart").addEventListener(
  "wheel",
  (event) => {
    const view = MAP_VIEWS.large;
    if (!view.scene) return;
    event.preventDefault();
    const [px, py] = sheetPoint(view, event);
    zoomMap(view, view.zoom.k * Math.exp(-event.deltaY * 0.0016), px, py);
  },
  { passive: false },
);
// one step back on the map: out of a trace or a reach, then off the file picked. false when
// there was nothing to step back from
function stepBackOnMap() {
  if (ground.tracing || ground.trace || ground.impact) {
    Object.assign(ground, { tracing: false, trace: null, impact: null });
    showPeaks();
    showAllFacts();
    return true;
  }
  if (!ground.picked) return false;
  pickFile(ground.picked, true);
  return true;
}
// a press on the small map's bare ground steps back, as there is no other way off a file there
$("map-chart").addEventListener("click", (event) => {
  if (!event.target.closest?.(".peak")) stepBackOnMap();
});
// a drag on the ground moves it. a press on a peak is a pick, not a drag, and a press on the
// ground that goes nowhere steps back
$("map-large-chart").addEventListener("pointerdown", (event) => {
  const view = MAP_VIEWS.large;
  if (!view.scene || event.button !== 0 || event.target.closest?.(".peak")) return;
  const svg = $(view.svg);
  // one drag at a time: a second finger down does not move the ground twice
  if (svg.classList.contains("held")) return;
  let [lastX, lastY] = sheetPoint(view, event);
  let went = 0;
  const move = (now) => {
    const [x, y] = sheetPoint(view, now);
    went += Math.abs(x - lastX) + Math.abs(y - lastY);
    view.zoom.x += x - lastX;
    view.zoom.y += y - lastY;
    [lastX, lastY] = [x, y];
    holdScene(view, false);
  };
  const end = (last) => {
    svg.removeEventListener("pointermove", move);
    svg.removeEventListener("pointerup", end);
    svg.removeEventListener("pointercancel", end);
    svg.classList.remove("held");
    if (last.type === "pointerup" && went < 3) stepBackOnMap();
  };
  svg.classList.add("held");
  // the drag goes on when the pointer leaves the map. a pointer the system does not know cannot
  // be held, and the drag then ends at the map's edge
  try {
    svg.setPointerCapture(event.pointerId);
  } catch {}
  svg.addEventListener("pointermove", move);
  svg.addEventListener("pointerup", end);
  svg.addEventListener("pointercancel", end);
});

// which files stand out, as the three buttons over the large map say
function showStandingOut() {
  for (const button of document.querySelectorAll("#map-show button")) button.setAttribute("aria-checked", String(button.dataset.show === ground.show));
  showPeaks();
}
for (const button of document.querySelectorAll("#map-show button")) {
  button.onclick = () => {
    ground.show = button.dataset.show;
    showStandingOut();
  };
}

// the large map drawn to the size it is given, so a name is as large here as anywhere in the window
function sizeMapLarge() {
  const view = MAP_VIEWS.large;
  const box = $(view.svg).getBoundingClientRect();
  if (box.width > 200 && box.height > 200) [view.wide, view.high] = [Math.round(box.width), Math.round(box.height)];
  Object.assign(view.zoom, { k: 1, x: 0, y: 0 });
  drawMap(view);
}
function openMapLarge() {
  if (!ground.graph) return;
  $("map-large").hidden = false;
  sizeMapLarge();
  showStandingOut();
  $("map-find").value = "";
  $("map-find").focus();
}
// the window's size changed under the large map: drawn again for the room it now has
let mapSized = 0;
window.addEventListener("resize", () => {
  if ($("map-large").hidden || !ground.graph) return;
  clearTimeout(mapSized);
  mapSized = setTimeout(() => !$("map-large").hidden && ground.graph && sizeMapLarge(), 120);
});
function closeMapLarge() {
  if ($("map-large").hidden) return;
  $("map-large").hidden = true;
  clearTimeout(mapFound);
  ground.tracing = false;
  if (mapShown(MAP_VIEWS.small)) {
    showPeak(MAP_VIEWS.small, pickedPeak());
    showFacts(MAP_VIEWS.small);
  }
}
$("map-grow").onclick = openMapLarge;
$("map-shrink").onclick = closeMapLarge;
$("map-fit").onclick = fitMap;
// a file found by a part of its path, by a name it defines, or by its folder: the best ranked
// one that fits what was typed
function findOnMap(typed) {
  const nodes = ground.graph.nodes;
  const has = (text) => String(text).toLowerCase().includes(typed);
  return nodes.find((node) => has(fileName(node.path))) || nodes.find((node) => has(node.path)) || nodes.find((node) => (node.names || []).some(has)) || null;
}
const foundOnMap = () => {
  const typed = $("map-find").value.trim().toLowerCase();
  return typed && ground.graph ? findOnMap(typed) : null;
};
// the file that fits is shown on the map at each letter, and picked when the typing stops or at
// Enter: the engine is not asked about every file a half typed name fits. while a trace waits
// for its end only Enter picks, or the first letter would end it
let mapFound = 0;
$("map-find").oninput = () => {
  clearTimeout(mapFound);
  if (!ground.graph) return;
  const found = foundOnMap();
  if (!$("map-find").value.trim()) {
    if (ground.picked && !ground.tracing) pickFile(ground.picked, true);
    else showPeaks();
    return;
  }
  showPeak(MAP_VIEWS.large, found ? peakOf(found.path) : pickedPeak());
  if (found && !ground.tracing && found.path !== ground.picked) mapFound = setTimeout(() => pickFile(found.path), 250);
};
$("map-find").addEventListener("keydown", (event) => {
  if (event.key !== "Enter") return;
  event.preventDefault();
  clearTimeout(mapFound);
  const found = foundOnMap();
  if (found && found.path !== ground.picked) pickFile(found.path);
});
// Esc steps back: out of a trace or a reach, then off the file picked, then out of the map
document.addEventListener(
  "keydown",
  (event) => {
    // settings opened over the map take their own keys first
    if ($("map-large").hidden || setup || !$("prefs").hidden) return;
    const typing = event.target instanceof Element && event.target.closest("input, textarea");
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!stepBackOnMap()) closeMapLarge();
    } else if (!typing && (event.key === "f" || event.key === "F") && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      fitMap();
    }
  },
  true,
);

const modelName = (model) => [...$("model").options].find((option) => option.value === model)?.textContent || model || "";
// the model on a new session's card: none named while none is connected
const glanceModel = () => ($("model").value ? "· " + modelName($("model").value) : "");

function showAgents() {
  const list = $("agent-list");
  list.replaceChildren();
  // a state is named only while there is one worth reading: working, or failed
  const own = el("li", "own");
  // laid out as a helper's row is: the name, and beneath it what runs it, how it goes, its cost
  const about = el("span", "meta");
  about.append(el("span", "state", modelName(turn ? turn.model : $("model").value)));
  if (busy) about.append(el("span", "state working", "working"));
  about.append(el("span", "cost", all.priced ? money(all.dollars) : ""));
  own.append(el("span", "who", "This session"), about);
  list.append(own);
  for (const helper of camp.helpers.values()) {
    // the task gets the row's width; what ran it, how it went and its cost sit beneath
    const row = el("li", "helper" + (helper.state === "done" ? " finished" : ""));
    const who = el("span", "who", "Helper: " + helper.task);
    who.title = helper.task;
    const meta = el("span", "meta");
    if (helper.model) meta.append(el("span", "state", modelName(helper.model)));
    meta.append(el("span", "state " + helper.state, helper.state));
    if (helper.dollars) meta.append(el("span", "cost", money(helper.dollars)));
    row.append(who, meta);
    list.append(row);
  }
}

// the files that are not as they were at the session's first save point, asked of the folder
// itself. while the agent works the list holds what the file tools touched; a file a command
// made is not among those, and after a restore the list named files that were back as before.
async function refreshFiles() {
  const since = all.saves[0]?.id;
  if (!since || !folder || replaying) return;
  const asked = folder;
  const now = await invoke("changed_files", { workspace: folder, id: since }).catch(() => null);
  // an answer that came after the window moved on belongs to what it left
  if (!Array.isArray(now) || folder !== asked || all.saves[0]?.id !== since) return;
  all.files.clear();
  for (const path of now) all.files.add(path);
  // what the change holds, read off the files: the agent need not have said it
  const found = await invoke("noticed", { workspace: folder, id: since }).catch(() => null);
  if (folder === asked && all.saves[0]?.id === since) all.noticed = Array.isArray(found) ? found : null;
  showPanel();
}

// what changed in one file since the session's first save point, shown over the conversation.
// `diffOf` is the file on show.
let diffOf = null;
async function showDiff(path) {
  const since = all.saves[0]?.id;
  if (!since || !folder) return;
  const body = $("diff-body");
  let change;
  try {
    change = await invoke("file_diff", { workspace: folder, id: since, path });
  } catch (problem) {
    change = { state: "unknown", binary: true, hunks: [], added: 0, removed: 0, problem: String(problem) };
  }
  diffOf = path;
  $("diff-path").textContent = path;
  $("diff-count").textContent = change.binary ? "" : `+${change.added} \u2212${change.removed}`;
  body.replaceChildren();
  const say = (words) => body.append(el("div", "said", words));
  if (change.problem) say(change.problem);
  else if (change.state === "same") say("This file is as it was when the session began.");
  else if (change.binary) say(`This file was ${change.state}. It is not text, or too long to show line by line.`);
  else if (change.state === "removed") say("This file was removed. What it held:");
  else if (change.state === "changed" && !change.hunks.length) say("Only the line endings or the last line break of this file changed. Every line reads as it did.");
  for (const hunk of change.hunks) {
    const part = el("div", "hunk");
    let [before, after] = [hunk.before_start, hunk.after_start];
    if (change.hunks.length > 1 || before > 1) part.append(el("div", "at", `line ${after}`));
    for (const line of hunk.lines) {
      const row = el("div", "line " + line.kind);
      const n = line.kind === "removed" ? before : after;
      const mark = line.kind === "added" ? "+" : line.kind === "removed" ? "\u2212" : " ";
      row.append(el("span", "n", String(n)), el("span", "text", `${mark} ${line.text}`));
      part.append(row);
      if (line.kind !== "added") before += 1;
      if (line.kind !== "removed") after += 1;
    }
    body.append(part);
  }
  $("diff").hidden = false;
  body.scrollTop = 0;
  showPanel();
}
function closeDiff() {
  if ($("diff").hidden) return;
  $("diff").hidden = true;
  diffOf = null;
  showPanel();
}

// Restore puts the whole folder back, so it takes two presses: the first says what the second
// will do. `armed` is the save point the next press restores.
let armed = null;
function disarm() {
  armed = null;
  $("restore-text").textContent = "Restore";
}

function emptyState() {
  const empty = el("div");
  empty.id = "empty";
  fillEmpty(empty);
  return empty;
}

// a new session. with a folder: a card of what is going on in it, and a few ways to start that
// fit it. what git says arrives a moment later; until then the card shows the folder alone.
function fillEmpty(empty) {
  empty.replaceChildren(mark("mark big"));
  if (!folder) {
    empty.append(el("p", "", "Choose a folder as your workspace."));
    return;
  }
  const card = el("div", "glance");
  empty.append(card);
  showGlance(card, null);
  const asked = folder;
  invoke("glance", { workspace: folder })
    .then((seen) => {
      if (folder === asked && card.isConnected && seen) showGlance(card, seen);
    })
    .catch(() => {});
}
function showGlance(card, seen) {
  const top = el("div", "top");
  top.append(icon("i-folder", "dim"), el("span", "", fileName(folder)), el("span", "dim glance-model", glanceModel()));
  const count = seen ? seen.changed.length + seen.more : 0;
  if (seen) {
    const branch = el("span", "branch");
    branch.append(icon("i-branch", "small"), el("span", "", seen.branch ? `${seen.branch} · ` : ""));
    branch.append(count ? el("b", "", `${count} changed`) : el("span", "", "clean"));
    top.append(branch);
  }
  card.replaceChildren(top);
  if (count) {
    card.append(el("h3", "", "Your changes"));
    const files = el("div", "files");
    for (const file of seen.changed) {
      const lines = el("span", "n");
      if (file.new) lines.textContent = "new";
      else {
        if (file.added) lines.append(el("span", "add", `+${file.added}`));
        if (file.added && file.removed) lines.append(" ");
        if (file.removed) lines.append(el("span", "del", `−${file.removed}`));
      }
      files.append(el("span", "", file.path), lines);
    }
    if (seen.more) files.append(el("span", "n", `and ${seen.more} more`), el("span"));
    card.append(files);
  }
  card.append(el("h3", "", "Try"));
  const tries = el("div", "try");
  const ways = [
    count ? ["i-search", `Review my ${count} uncommitted change${count === 1 ? "" : "s"}`] : null,
    ["i-list", "Explain how this project is laid out"],
    ["i-shell", "Run the tests and fix what fails"],
  ].filter(Boolean);
  for (const [glyph, words] of ways) {
    const button = el("button");
    button.append(icon(glyph), el("span", "", words));
    // into the box, not sent: the person reads it and presses Enter
    button.onclick = () => {
      $("message").value = words;
      $("message").focus();
    };
    tries.append(button);
  }
  card.append(tries);
}

function resetConversation() {
  transcript.replaceChildren(emptyState());
  Object.assign(all, { ms: 0, input: 0, output: 0, read: 0, dollars: 0, priced: true, saves: [], savesOff: false, noticed: null });
  all.files.clear();
  Object.assign(plan, { goal: "", steps: [], behind: 0, finished: false, clocks: [] });
  plan.from.clear();
  // basecamp starts over with the conversation
  camp.cards = [];
  camp.approved.clear();
  camp.rejected.clear();
  camp.rejecting = null;
  camp.corrected.clear();
  camp.correcting = null;
  camp.said = [];
  camp.helpers.clear();
  camp.lit.clear();
  camp.at = "";
  showCards();
  chosen = null;
  disarm();
  closeDiff();
  $("context").textContent = "0%";
  $("context-bar").style.width = "0";
  $("tokens-in").textContent = "0";
  $("tokens-out").textContent = "0";
  $("session").textContent = "No save point yet";
  nameTab("New session");
  // what was allowed for one session does not pass to the next, and the engine starts over too
  showGate("write", true);
  showGate("network", false);
  showGate("shell", false);
  $("restore-note").textContent = "";
  setBusy(false);
  showPanel();
}

// ------------------------------------------------------------ a message and its reply

// `at` is when it was said, for a session drawn again from its log: every message of a
// session three days old was stamped with the minute it was reopened.
function block(isYou, at = 0) {
  transcript.querySelector("#empty")?.remove();
  const box = el("div", "turn");
  const who = el("div", "who");
  if (isYou) who.append(el("span", "avatar"), el("span", "speaker", "You"));
  else who.append(mark("mark"));
  who.append(el("span", "time", at ? stamp(at) : clock()));
  box.append(who);
  transcript.append(box);
  return { box, who };
}

// a provider's error ends in the JSON it sent. what a person reads of it is its message: the
// whole object, braces and types, was shown under a refused key
function plainError(text) {
  const at = text.indexOf("{");
  if (at < 0) return text;
  try {
    const sent = JSON.parse(text.slice(at));
    const message = sent?.error?.message || sent?.message || sent?.detail;
    if (typeof message === "string" && message.trim()) return text.slice(0, at) + message.trim();
  } catch {}
  return text;
}

function tally() {
  const t = turn;
  // a climb's tries keep their own count, in their own sessions: a line of this turn's would read 0
  if (t.climb) return;
  const line = el("div", "tally");
  const first = el("span", "first");
  first.append(icon("i-clock", "small"), el("b", "", span(Math.round((Date.now() - t.started) / 1000))));
  line.append(first);
  const figure = (value, word, title) => {
    const part = el("span");
    part.append(el("b", "", value), document.createTextNode(word ? " " + word : ""));
    part.title = title;
    line.append(part);
  };
  // sent and written apart, as at the top of the window, and the word in full
  const tokens = el("span", "pair");
  tokens.append(icon("i-up", "small"), el("b", "", short(t.input)), icon("i-downarrow", "small"), el("b", "", short(t.output)), document.createTextNode("tokens"));
  tokens.title = "Tokens sent to the model and tokens it wrote, for this reply";
  line.append(tokens);
  // how fast it wrote, from its first word to its last. under a second of writing is too little
  // to divide by, and a reply that reasoned out of sight was never timed: then no rate at all
  if (t.wrote && t.writingMs >= 1000) figure(Math.round((1000 * t.wrote) / t.writingMs).toLocaleString(), "tokens/s", "How fast it wrote, from its first word to its last. Replies where it thought out of sight are left out: that time can't be measured");
  if (t.input) figure(Math.round((100 * t.read) / t.input) + "%", "cached", "Share of the tokens sent that came from the cache, at a tenth of the price or less");
  if (t.dollars !== null) figure(money(t.dollars), "", "Tokens at list price, not a bill");
  if (t.replyText) {
    line.append(el("span", "spacer"));
    const copy = el("button", "icon-button");
    copy.title = "Copy the reply";
    copy.append(icon("i-copy"));
    const text = t.replyText;
    copy.onclick = () => navigator.clipboard.writeText(text);
    line.append(copy);
  }
  t.box.append(line);
}

// a line sent while the agent works. it reads it at its next step, and the line says when it has.
async function steer(text) {
  const line = el("li", "step noted");
  const words = el("span", "target", text);
  words.title = text;
  line.append(icon("i-note"), el("span", "verb", "Note"), words, el("span", "took", "Queued"));
  // a climb's notes stay in view above its tries: each holds until the climb is over
  line.title = turn.climb ? "Sent while it climbs. The try running reads it at its next step, and every try after it is told it." : "Sent while it works. It reads this at its next step.";
  (turn.noted || turn.steps).append(line);
  queued.set(text, line);
  $("message").value = "";
  follow();
  try {
    await invoke("note", { tab: TAB, text });
  } catch (problem) {
    line.lastChild.textContent = String(problem);
    line.classList.add("failed");
    queued.delete(text);
  }
}

// the two blocks of a turn: what the person said, and the agent's answer to fill in
// pictures pasted into the message box, to go with the next message: each as the address the
// page shows it by and as the base64 the engine takes
let pasted = [];
const MAX_PICTURES = 5;
const MAX_PICTURE_CHARS = 9_300_000; // seven megabytes, in base64

function showPasted() {
  const strip = $("pasted");
  strip.replaceChildren();
  strip.hidden = pasted.length === 0;
  pasted.forEach((picture, at) => {
    const chip = el("span", "picture");
    const image = el("img");
    image.src = picture.url;
    image.alt = "Pasted picture";
    const off = el("button", "", "\u00d7");
    off.title = "Take this picture off";
    off.setAttribute("aria-label", "Take this picture off");
    off.onclick = () => {
      pasted.splice(at, 1);
      showPasted();
    };
    chip.append(image, off);
    strip.append(chip);
  });
}

// `pictures` are the ones just sent with it. `logged` is for a session drawn from its log, which
// says how many came with a message and does not hold them.
// `ranOn` is the model a turn drawn from a log ran on; a turn sent now runs on the one picked
function open(text, pictures = [], logged = 0, at = 0, ranOn = null) {
  const first = transcript.querySelector(".turn") === null;
  const you = block(true, at);
  you.box.append(el("div", "said", text));
  if (pictures.length || logged) {
    const strip = el("div", "said-with");
    for (const picture of pictures) {
      const image = el("img");
      image.src = picture.url;
      image.alt = "Picture sent with the message";
      strip.append(image);
    }
    if (!pictures.length) strip.textContent = logged === 1 ? "with 1 picture" : `with ${logged} pictures`;
    you.box.append(strip);
  }
  if (first) nameTab(text.split("\n")[0].slice(0, 60));
  const { box, who } = block(false, at);
  const count = el("span", "count", "");
  who.append(count);
  const steps = el("ul", "steps");
  box.append(steps);
  const model = ranOn === null ? $("model").value : ranOn;
  plan.from.clear();
  // `since` is the save point the folder was at when the request began, for its card in basecamp
  turn = { box, steps, count, tools: 0, facts: [], replyStart: 0, lines: new Map(), started: Date.now(), wrote: 0, writingMs: 0, input: 0, output: 0, read: 0, dollars: PRICES[model] ? 0 : null, model, replyText: "", flags: [], said: text, since: all.saves.at(-1)?.id || null };
  camp.said.push(text);
  setBusy(true);
  showPanel();
  // a message just sent is what the person wants to see, wherever they had scrolled
  follow(true);
  return { box, model };
}

async function halt() {
  setBusy(true, "Stopping");
  await invoke("stop", { tab: TAB });
}

// a message is on its way to the engine: between the Enter and the turn that shows it
let starting = false;

async function send() {
  const text = $("message").value.trim();
  if (busy) {
    // while it works, a line is a note for its next step. stopping is the button's job.
    if (text && turn) await steer(text);
    return;
  }
  // a second Enter arrives while the first is still asking the engine about the key. without
  // this both went on, and one message became two turns.
  if (!text || starting) return;
  // a line that begins with ! is a command of the person's own, not a message
  if (text.startsWith("!")) return runOwn(text.slice(1).trim());
  // in the climb mode what is typed is the goal of a climb
  if (mode === "climb") return climbFromBox(text);
  starting = true;
  try {
    await begin(text);
  } finally {
    starting = false;
  }
}

// a command the person runs themselves: at once, with no model and no question. what it
// printed is shown here, and the agent is told with their next message.
async function runOwn(command) {
  if (!command || starting) return;
  if (!folder) {
    await chooseFolder();
    if (!folder) return;
  }
  starting = true;
  $("message").value = "";
  const shown = showRan(command, null);
  try {
    fillRan(shown, await invoke("run_own", { tab: TAB, workspace: folder, command }));
  } catch (problem) {
    shown.out.textContent = String(problem);
    shown.box.classList.add("failed");
  } finally {
    starting = false;
  }
  follow(true);
}

function showRan(command, ran) {
  transcript.querySelector("#empty")?.remove();
  const box = el("div", "ran");
  const out = el("pre", "ran-out", "Running");
  box.append(el("div", "ran-line", `! ${command}`), out);
  transcript.append(box);
  if (ran) fillRan({ box, out }, ran);
  follow(true);
  return { box, out };
}

function fillRan(shown, ran) {
  shown.out.textContent = (ran.output || "").trimEnd() || "(no output)";
  const ended = ran.timed_out ? "stopped after 120 seconds" : ran.code === 0 ? "" : `exit code ${ran.code ?? "none"}`;
  if (ended) shown.box.append(el("div", "ran-end", ended));
}

async function begin(text) {
  if (!folder) {
    await chooseFolder();
    if (!folder) return;
  }
  if (!(await invoke("connected", { model: $("model").value }))) {
    openSetup();
    return;
  }
  $("message").value = "";
  const pictures = pasted;
  pasted = [];
  showPasted();
  // a button from an earlier plan would start work on a plan that is no longer the last word
  transcript.querySelectorAll(".go-ahead").forEach((button) => button.remove());
  const planFirst = mode === "plan";
  // until done: the checks typed, and a fresh reviewer. for this message, not the ones after it
  const checked = mode === "until";
  const until = checked ? $("until-checks").value.split(",").map((check) => check.trim()).filter(Boolean) : null;
  if (checked) setMode("chat");
  const { box, model } = open(text, pictures);
  turn.planned = planFirst;
  try {
    await invoke("send", { tab: TAB, workspace: folder, text, model, effort: effort() || null, pictures: pictures.map((picture) => picture.data), planFirst, until, review: checked });
  } catch (problem) {
    box.append(el("div", "problem", String(problem)));
    turn = null;
    setBusy(false);
    // not sent: the pictures are the person's to send again
    pasted = pictures;
    showPasted();
  }
}

// the system's own picker, opened where the work is and not wherever it was last used
async function chooseFolder() {
  if (busy) return null;
  const picked = await pick({ directory: true, multiple: false, title: "Project folder", defaultPath: folder || undefined });
  if (typeof picked !== "string" || !picked) return null;
  await useFolder(picked);
  return picked;
}

// the folders worked in before, the latest first, kept by the window: the way back to one is a click
const KEPT_FOLDERS = 6;
function recentFolders() {
  try {
    const kept = JSON.parse(localStorage.getItem("folders") || "[]");
    return Array.isArray(kept) ? kept.filter((one) => typeof one === "string" && one) : [];
  } catch {
    return [];
  }
}
function keepFolders(list) {
  localStorage.setItem("folders", JSON.stringify(list.slice(0, KEPT_FOLDERS)));
}

// a folder used now goes to the top of the list
const rememberFolder = (one) => keepFolders([one, ...recentFolders().filter((other) => other !== one)]);

async function useFolder(picked) {
  if (busy || !picked) return;
  // a folder on the list may have been moved or deleted since. the engine is asked; an engine
  // that cannot say leaves the folder to be tried.
  const there = await invoke("is_folder", { path: picked }).catch(() => undefined);
  if (there === false) {
    keepFolders(recentFolders().filter((one) => one !== picked));
    $("state").textContent = `${fileName(picked)} is gone. It is off the list`;
    return;
  }
  rememberFolder(picked);
  if (picked === folder) return;
  folder = picked;
  localStorage.setItem("folder", folder);
  showFolder();
  if (camp.part === "dashboard") refreshClimb();
  if (camp.part === "map") loadMap();
  // another folder is another conversation
  await invoke("new_conversation", { tab: TAB });
  resetConversation();
}

// ------------------------------------------------------------ menus

// a menu of the app's own on the button that opens it. one is open at a time. a choice, Esc or
// a click anywhere else closes it.
let openMenu = null;
function closeMenu() {
  if (!openMenu) return;
  openMenu.menu.hidden = true;
  openMenu.button.setAttribute("aria-expanded", "false");
  openMenu = null;
}
// items: { glyph, words, sub, current, off, title, act }, or null for a rule between two groups
function showMenu(button, menu, items) {
  const again = openMenu !== null && openMenu.menu === menu;
  closeMenu();
  // a second click on the button puts the menu away
  if (again) return;
  menu.replaceChildren();
  for (const item of items) {
    if (item === null) {
      menu.append(el("div", "menu-rule"));
      continue;
    }
    const row = el("button", item.current ? "menu-item current" : "menu-item");
    row.setAttribute("role", "menuitem");
    row.disabled = Boolean(item.off);
    if (item.title) row.title = item.title;
    row.append(icon(item.glyph), el("span", "words", item.words));
    if (item.sub) row.append(el("span", "sub", item.sub));
    row.onclick = () => {
      closeMenu();
      item.act();
    };
    menu.append(row);
  }
  menu.hidden = false;
  button.setAttribute("aria-expanded", "true");
  openMenu = { button, menu };
  (menu.querySelector(".menu-item.current:not(:disabled)") || menu.querySelector(".menu-item:not(:disabled)"))?.focus();
}
document.addEventListener("click", (event) => {
  if (openMenu && event.target instanceof Node && !openMenu.menu.contains(event.target) && !openMenu.button.contains(event.target)) closeMenu();
});
// taken before any other key handler: Esc is also the key that declines a question, and with a
// menu open it closes the menu and nothing else
document.addEventListener(
  "keydown",
  (event) => {
    if (!openMenu) return;
    const rows = [...openMenu.menu.querySelectorAll(".menu-item:not(:disabled)")];
    if (event.key === "Escape") {
      const button = openMenu.button;
      closeMenu();
      button.focus();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const at = rows.indexOf(document.activeElement);
      rows[(at + (event.key === "ArrowDown" ? 1 : rows.length - 1)) % rows.length]?.focus();
    } else return;
    event.preventDefault();
    event.stopImmediatePropagation();
  },
  true,
);

const above = (path) => path.replace(/[\\/]+$/, "").replace(/[\\/][^\\/]*$/, "");
// the end of a long path is what tells two folders apart, so the end is the part that is shown
const tail = (path, most = 42) => (path.length > most ? "…" + path.slice(1 - most) : path);
const SYSTEM = /Windows/i.test(navigator.userAgent) ? "windows" : /Macintosh|Mac OS X/i.test(navigator.userAgent) ? "mac" : "linux";
const SHOW_IN = { windows: "Show in Explorer", mac: "Show in Finder", linux: "Show in the file manager" }[SYSTEM];

// the folder in use first, then the ones worked in before, then the two ways out: the
// system's picker, and the folder itself in the file manager
function folderMenu() {
  const others = recentFolders().filter((one) => one !== folder);
  // nothing to choose between yet: straight to the picker
  if (!folder && !others.length) return chooseFolder();
  const wait = busy ? "Wait for the work under way to end" : "";
  const items = [];
  if (folder) items.push({ glyph: "i-check", words: fileName(folder), sub: tail(above(folder)), current: true, title: folder, act: () => {} });
  for (const one of others) items.push({ glyph: "i-folder", words: fileName(one), sub: tail(above(one)), off: busy, title: wait || one, act: () => useFolder(one) });
  items.push(null);
  items.push({ glyph: "i-plus", words: "Open another folder", off: busy, title: wait, act: chooseFolder });
  if (folder) {
    items.push({
      glyph: "i-folder",
      words: SHOW_IN,
      act: () => invoke("show_folder", { path: folder }).catch((problem) => ($("state").textContent = String(problem))),
    });
  }
  showMenu($("folder"), $("folder-menu"), items);
}

// how hard the model thinks. nothing kept is the model's own default, and then nothing is sent.
const EFFORTS = [
  ["", "Default", ""],
  ["low", "Low", "Low"],
  ["medium", "Medium", "Medium"],
  ["high", "High", "High"],
  ["xhigh", "Extra-high", "Extra-high"],
  ["max", "Max", "Max"],
];
const effort = () => localStorage.getItem("effort") || "";

// the models, with the one picked marked, then how hard it thinks. the model is kept by the
// list in the page, the effort in local storage.
function modelMenu() {
  const select = $("model");
  // nothing connected: the button is the way to connect
  if (!select.options.length) return openSetup();
  const items = [];
  // a rule between one provider's models and the next one's
  let group = null;
  for (const option of select.options) {
    if (group !== null && option.dataset.provider !== group) items.push(null);
    group = option.dataset.provider;
    items.push({
      glyph: option.value === select.value ? "i-check" : "i-model",
      words: option.textContent,
      current: option.value === select.value,
      act: () => {
        select.value = option.value;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      },
    });
  }
  items.push({ glyph: "i-plus", words: "Connect a model", act: () => openSetup() });
  items.push(null);
  for (const [value, words] of EFFORTS) {
    items.push({
      glyph: value === effort() ? "i-check" : "i-model",
      words,
      current: value === effort(),
      title: value === "max" ? "Slowest and dearest" : value === "" ? "Medium on Opus 5.5 and Haiku 5.5" : "",
      act: () => {
        if (value) localStorage.setItem("effort", value);
        else localStorage.removeItem("effort");
        showModel();
      },
    });
  }
  showMenu($("model-button"), $("model-menu"), items);
}
function showModel() {
  const select = $("model");
  $("model-name").textContent = select.selectedOptions[0]?.textContent || select.value || "Connect a model";
  const card = document.querySelector("#empty .glance-model");
  if (card) card.textContent = glanceModel();
  const shown = EFFORTS.find(([value]) => value === effort())?.[2] || "";
  $("effort-name").textContent = shown;
  $("effort-name").hidden = !shown;
}

// a round of work until done: each check and each verdict as a line under the turn
function roundLine(kind, words) {
  if (!turn) return;
  turn.box.append(el("div", `round ${kind}`, words));
  follow();
}

function onEvent(event) {
  if (event.type === "check") {
    const how = event.passed ? "passed" : event.code == null ? "failed" : `failed (exit ${event.code})`;
    roundLine(event.passed ? "passed" : "failed", `Round ${event.round}: ${event.command} ${how}`);
  }
  if (event.type === "review") {
    const said = (event.said || "").trim();
    roundLine(event.passed ? "passed" : "failed", `Round ${event.round}: the reviewer says ${event.passed ? "PASS" : "FAIL"}${said && !event.passed ? ": " + said : ""}`);
  }
  if (event.type === "round_undone") roundLine("failed", `Round ${event.round}: its changes broke a check that passed before, and were undone`);
  if (event.type === "snapshot") {
    // a save point is named by what the folder held, so two in a row with nothing changed between are one
    if (all.saves.at(-1)?.id !== event.id) all.saves.push({ id: event.id, label: event.label, when: stamp(event.ts_ms) });
    $("session").textContent = "Save point " + event.id.slice(0, 7);
    showPanel();
  }
  if (event.type === "user_message") {
    // the agent has taken in what the person sent: every queued note inside it is read now
    for (const [text, line] of queued) {
      if (!event.text.includes(text)) continue;
      line.lastChild.textContent = "Read";
      line.classList.add("read");
      queued.delete(text);
    }
  }
  if (event.type === "pruned" && turn) {
    // the default way a long session is shortened. said in the open: the agent no longer has them
    const line = el("li", "step noted read");
    line.append(icon("i-fold"), el("span", "verb", "Shortened"), el("span", "target", `the output of ${event.outputs} earlier tool call${event.outputs === 1 ? "" : "s"} was dropped`), el("span", "took", ""));
    line.title = "Every message and reply is kept. The full record stays on disk.";
    turn.steps.append(line);
    follow();
  }
  if (event.type === "compacted" && turn) {
    // the older turns are now a summary. said in the open, because a summary can drop a detail.
    const line = el("li", "step noted read");
    // a summary that was asked for and did not come is said too: it was paid for
    const words = el("span", "target", event.summarized ? `${event.summarized} earlier messages are now a summary` : "no summary came, the session goes on whole");
    line.append(icon("i-fold"), el("span", "verb", event.summarized ? "Shortened" : "Tried to shorten"), words, el("span", "took", ""));
    line.title = "The latest turns are kept word for word. The full record stays on disk.";
    turn.steps.append(line);
    // writing the summary is a request like any other, and is counted like one
    const used = event.usage || {};
    spend(used, used.input_tokens ? cost(turn.model, used) : 0);
    showPanel();
    follow();
  }
  // the rules went into the session, or went in again because their file changed
  if (event.type === "rules") showRules(event.from);
  if (event.type === "tool_spent" && turn) {
    // a tool's own request to the model, as a web lookup makes: counted like a reply, and a
    // search is paid for apiece on top
    const used = event.usage || {};
    // a lookup may be done by another model than the conversation's, at that model's price
    const tokens = cost(event.model || turn.model, used, true);
    const dollars = tokens === null ? null : tokens + (event.searches || 0) * SEARCH_PRICE;
    spend(used, dollars);
    const helper = camp.helpers.get(event.call_id);
    if (helper && dollars !== null) helper.dollars += dollars;
    if (helper && event.model) helper.model = event.model;
    showPanel();
  }
  if (!turn) return;
  if (event.type === "model_response") {
    turn.replyStart = turn.facts.length;
    const usage = event.usage;
    // only the replies the engine timed from the first word to the last count to how fast it
    // wrote. one that reasoned out of sight has tokens in the count and no time to set them against
    if (event.writing_ms > 0) {
      turn.wrote += usage.output_tokens || 0;
      turn.writingMs += event.writing_ms;
    }
    // a fallback that answered in place of the model picked is paid at its own price
    spend(usage, cost(event.model || turn.model, usage));
    // only Anthropic's models are known to hold a million tokens. for another provider's, or a
    // local one, a share of a million would be a number about nothing: the count is shown instead
    if (/^(chatgpt|gemini|other):/.test(turn.model || "")) {
      $("context").textContent = short(usage.input_tokens);
      $("context-bar").style.width = "0";
    } else {
      const full = Math.min(100, (100 * usage.input_tokens) / WINDOW);
      $("context").textContent = (full > 0 && full < 1 ? "<1" : Math.round(full)) + "%";
      $("context-bar").style.width = Math.max(full, full > 0 ? 4 : 0) + "%";
    }
    $("tokens-in").textContent = short(all.input);
    $("tokens-out").textContent = short(all.output);
    // the whole reply is here now, so what was shown while it was written goes
    turn.live?.remove();
    turn.live = null;
    // closing words sent together with the final plan end the turn, as the engine has it. they
    // are the answer, and were drawn as a remark among the steps.
    const closing = event.text && closesThePlan(event.tool_calls);
    if (event.text && event.tool_calls.length && !closing) {
      // a remark made on the way, before more steps
      const note = el("li", "note");
      prose(note, event.text);
      turn.steps.append(note);
    }
    for (const call of event.tool_calls) {
      const args = call.args || {};
      // the plan is drawn in the side panel, not as a step of the work
      if (call.name === "set_plan") continue;
      // a step in the browser reads "Browser  click Learn more": what it did, then to what
      const inBrowser = call.name.startsWith("browser__");
      const [verb, glyph] = inBrowser ? ["Browser", "i-globe"] : TOOLS[call.name] || [call.name, "i-tool"];
      const did = inBrowser ? call.name.replace(/^browser__(browser_)?/, "").replaceAll("_", " ") : "";
      // the colour the step will most likely get, so a command is red while it still waits for a yes.
      // the engine's own verdict replaces it when it comes.
      const guess = call.name === "shell" ? "irreversible" : call.name === "write_file" || call.name === "edit_file" ? "write" : "";
      const line = el("li", "step " + guess);
      // a skill's row names the skill, and the file of it that was read
      const ofSkill = call.name === "skill" ? [args.name, args.file].filter(Boolean).join(" ") : null;
      // the folder itself, as "." or "./", is named by the verb alone: "Listed", not "Listed ."
      const itself = /^\.[\\/]?$/.test(String(args.path ?? "").trim()) && ofSkill === null && args.command === undefined;
      const about = itself ? "" : String(ofSkill ?? args.command ?? args.path ?? args.pattern ?? args.query ?? args.url ?? args.task ?? args.element ?? args.text ?? "");
      const target = el("span", "target", inBrowser ? `${did} ${about}`.trim() : about);
      target.title = target.textContent;
      line.append(icon(glyph), el("span", "verb", verb), target, el("span", "took", ""));
      line.dataset.tool = call.name;
      line.dataset.path = args.path ?? "";
      turn.steps.append(line);
      turn.lines.set(call.id, line);
      turn.tools += 1;
      turn.facts.push({ verb, glyph, target: target.textContent });
      // where the agent is, for the code map: the file it reads or changes
      if (args.path && MAP_TOOLS.includes(call.name)) {
        camp.at = mapPath(args.path);
        camp.lit.add(camp.at);
      }
      // a helper sent to read and report, for basecamp's agents
      if (call.name === "consult" || call.name === "delegate") camp.helpers.set(call.id, { task: String(args.task || "").split("\n")[0], state: "working", model: null, dollars: 0 });
    }
    if (turn.tools) turn.count.textContent = turn.tools === 1 ? "1 tool" : `${turn.tools} tools`;
    if (event.text && (!event.tool_calls.length || closing)) {
      turn.reply?.remove();
      turn.reply = el("div", "reply");
      prose(turn.reply, event.text);
      turn.replyText = event.text;
      turn.box.append(turn.reply);
    }
    showPanel();
  } else if (event.type === "save_points_off") {
    // the folder is too big for save points, and the work goes on. Basecamp says why, under
    // Save points; nothing is put in the conversation
    all.savesOff = event.files;
    $("session").textContent = "Save points off";
    showPanel();
  } else if (event.type === "gate_decision") {
    const line = turn.lines.get(event.call_id);
    if (line) {
      line.classList.remove("write", "irreversible", "network");
      line.classList.add(event.effect);
      if (event.decision === "denied") {
        line.classList.add("declined");
        line.querySelector(".took").textContent = "Declined";
      }
    }
    closeAsk();
    if (busy) $("state").textContent = "Working";
  } else if (event.type === "tool_result") {
    const helper = camp.helpers.get(event.call_id);
    if (helper) {
      helper.state = event.ok ? "done" : "failed";
      showAgents();
    }
    const line = turn.lines.get(event.call_id);
    if (line && !line.classList.contains("declined")) {
      // a step too quick to time gets no figure rather than "0 ms"
      const took = event.ms >= 1000 ? (event.ms / 1000).toFixed(1) + " s" : event.ms > 0 ? event.ms + " ms" : "";
      line.querySelector(".took").textContent = event.ok ? took : "Failed";
      if (!event.ok) line.classList.add("failed");
      if (event.ok && line.dataset.path && (line.dataset.tool === "write_file" || line.dataset.tool === "edit_file")) {
        all.files.add(line.dataset.path);
        showPanel();
      }
    }
  }
  follow();
}

// ------------------------------------------------------------ the gate's switches

// the rows of the gate the person can change: what each says open and shut, and what a click
// would do. the state is the engine's. the row shows what the engine answers, never the click.
const GATE = {
  write: { id: "g-write", open: "Auto", shut: "Ask", toOpen: "File changes ask first. Click to let them run on their own", toShut: "File changes run on their own, behind a save point. Click to be asked before each one" },
  network: { id: "g-network", open: "Allowed", shut: "Ask", toOpen: "Web lookups and the browser ask first. Click to allow them for this session", toShut: "Web lookups and the browser run without asking, for this session. Click to be asked again" },
  shell: { id: "g-irreversible", open: "Allowed", shut: "Ask", toOpen: "Commands ask first. Click to allow them for this session", toShut: "Commands run without asking, for this session. Click to be asked again" },
};
// every switch of the row says the same: the one in Basecamp and the one in setup
function showGate(row, open) {
  const words = GATE[row];
  for (const button of document.querySelectorAll(`.gate-switch[data-row="${row}"]`)) {
    button.querySelector("span").textContent = open ? words.open : words.shut;
    button.setAttribute("aria-pressed", String(open));
    button.title = open ? words.toShut : words.toOpen;
  }
}
for (const button of document.querySelectorAll(".gate-switch")) {
  const row = button.dataset.row;
  showGate(row, button.getAttribute("aria-pressed") === "true");
  button.onclick = async () => {
    const open = button.getAttribute("aria-pressed") !== "true";
    try {
      const now = await invoke("set_gate", { tab: TAB, row, open });
      // every row, as the engine holds it now
      for (const name of Object.keys(GATE)) if (now && typeof now[name] === "boolean") showGate(name, now[name]);
    } catch (problem) {
      $("state").textContent = String(problem);
    }
  };
}

function closeAsk() {
  asked?.box.remove();
  asked = null;
}

// whether a reply's calls are only the plan with every step done, which is how the engine knows
// closing words from a remark on the way
function closesThePlan(calls) {
  if (!calls.length || !calls.every((call) => call.name === "set_plan")) return false;
  const steps = calls[calls.length - 1].args?.steps;
  return Array.isArray(steps) && steps.length > 0 && steps.every((step) => step && step.state === "done");
}

// how long a question is on screen before it takes an answer. a key or a click that was on its
// way to the question before, or to nothing at all, lands in this time.
const ASK_WAIT = 400;

// whether the question on screen takes an answer now
// a question takes an answer only when it can be seen: not in its first moment, and not while a
// file's changes cover it. under the diff, Esc meant "close this" and denied a command instead,
// and Enter or Space on the hidden button allowed one.
function answerable() {
  return asked !== null && Date.now() - asked.at >= ASK_WAIT && $("diff").hidden;
}

function onAsk(ask) {
  if (!turn) return;
  closeAsk();
  // the question has to be seen: a file on show gives way to it
  closeDiff();
  const box = el("div", "ask");
  // what is being asked, in full: the tool and what it will act on. the step line above shows
  // one argument, cut to the width of the window.
  const what = el("div", "what");
  what.append(el("span", "tool", ask.tool || ""), el("code", "", ask.detail || ""));
  box.append(what);
  const buttons = [];
  const choice = (n, label, key, allow, always, forever = false) => {
    const button = el("button");
    button.append(el("span", "n", String(n)), el("span", "label", label));
    if (key) button.append(el("kbd", "", key));
    button.onclick = () => {
      if (!answerable() || asked.box !== box) return;
      if (allow && always) showGate(ask.effect === "network" ? "network" : "shell", true);
      invoke("answer", { tab: TAB, id: ask.id, allow, always, effect: ask.effect, forever });
    };
    box.append(button);
    // by its number, which is the key that picks it: a choice that is not offered leaves a gap
    buttons[n - 1] = button;
    return button;
  };
  const first = choice(1, "Allow", "enter", true, false);
  // a yes for the rest of the session, where the engine offers one: it covers the kind of tool
  // that asked, which the engine names. a note to keep or a write to the rules is asked each time.
  if (ask.session) choice(2, `Allow ${ask.session} for this session`, "", true, true);
  // "Deny" stays the third choice, where a hand has learned to find it. the choice that lasts
  // comes after it, and says in words what it would remember.
  choice(3, "Deny", "esc", false, false);
  if (ask.forever) choice(4, `Always allow ${ask.forever} in this project`, "", true, false, true);
  // the keyboard goes to the question, unless the person is in a text box. it is never taken
  // from there, empty or not: a note being typed into the empty box, "and 2 more", allowed the
  // network for the session, and an Enter meant to send a note allowed a command. Tab goes to
  // the question from the message box.
  const typing = document.activeElement instanceof Element && document.activeElement.closest("textarea, input, select, [contenteditable]");
  if (typing) box.append(el("div", "hint", "Tab to answer with the keyboard"));
  turn.steps.append(box);
  asked = { box, buttons, effect: ask.effect, id: ask.id, at: Date.now() };
  $("state").textContent = "Waiting for you";
  follow(true);
  if (!typing) first.focus();
}

function onFinished(finished) {
  if (!turn) return;
  closeAsk();
  if (turn.climb && finished.text) {
    const said = el("div", "reply");
    prose(said, finished.text);
    turn.box.append(said);
  }
  // what the record says against the work, under the reply: a weakened test, "tests pass" with
  // no test run behind it. said, not blocked: the person may have asked for the change
  for (const flag of turn.flags || []) {
    const line = el("div", "flag");
    inline(line, `Check this: ${flag.text}`);
    turn.box.append(line);
  }
  if (finished.error) turn.box.append(el("div", "problem", plainError(finished.error)));
  else if (finished.stop !== "done") turn.box.append(el("div", "problem", finished.stop === "stopped" ? "Stopped" : `Stopped: ${finished.stop}`));
  all.ms += Date.now() - turn.started;
  tally();
  // no key yet, or one the provider refuses: the step that connects one comes back. a refused key
  // was a dead end before, every message failing with nowhere to put another.
  if (!replaying && finished.error && /API key|HTTP 401|authentication_error|x-api-key|Not connected|not signed in|sign-in has ended/i.test(finished.error)) {
    openSetup("The provider refused the key or the sign-in. Connect again.");
  }
  // a plan was asked for and came: one press starts the work on it
  // only when one was laid out. a message that needed no work was simply answered, and a
  // button to start it would start nothing.
  if (turn.planned && turn.laidOut && !finished.error && finished.stop === "done" && !finished.next) {
    const go = el("button", "go-ahead", "Start the work");
    go.title = "Go ahead with this plan. To change it, say what to change instead.";
    go.onclick = async () => {
      // one start for two quick presses, as for Enter in the message box
      if (busy || starting) return;
      starting = true;
      try {
        // the plan is made: what follows is the work
        if (mode === "plan") setMode("chat");
        await begin("Go ahead with the plan.");
      } finally {
        starting = false;
      }
    };
    turn.box.append(go);
  }
  addCard(turn, finished);
  if (!pinned && !replaying) {
    const card = camp.cards[0];
    const what = card.title.length > 48 ? card.title.slice(0, 47) + "…" : card.title;
    showUnread(`${what.charAt(0).toUpperCase()}${what.slice(1)} finished while this reply was unread`, () => {
      card.unread = false;
      showCards();
      card.box.scrollIntoView({ block: "start" });
    });
  }
  turn = null;
  // a note the agent never read, because the work was stopped or broke off. it is not sent on by
  // itself: it goes back into the message box, for the person to send again or to drop.
  if (finished.unread) {
    for (const [text, line] of queued) {
      line.lastChild.textContent = "Not read";
      line.classList.add("failed");
      queued.delete(text);
    }
    if (!$("message").value.trim()) $("message").value = finished.unread;
    // the button reads Send again, under a pointer that just pressed Stop. the second press
    // of a double click sent the note that had only now come back.
    sendAfter = Date.now() + 1000;
  }
  // a note that came in just as the work ended goes on as the next message, and the engine is already on it
  if (finished.next) {
    queued.delete(finished.next);
    open(finished.next);
    return;
  }
  setBusy(false);
  showPanel();
  follow();
  $("message").focus();
  // the session just worked in now heads the list
  if (!replaying) showSessions();
  refreshFiles();
  // the work may have moved the ground: files made, links changed. the map on screen is asked
  // for again only if it is this folder's; a tab at work behind another has its own
  if (!replaying) {
    movedGround.add(folder);
    if (!offScreen && camp.part === "map") loadMap();
  }
}

// the reply while it is being written, a piece at a time
function onText(piece) {
  if (!turn) return;
  if (!turn.live) {
    turn.live = el("div", "reply live");
    turn.liveText = "";
    turn.box.append(turn.live);
  }
  turn.liveText += piece;
  // drawn once a frame, however many pieces came since: drawn for every piece, a long reply
  // was drawn whole thousands of times, and the window lagged behind it
  if (turn.drawing) return;
  const drawn = turn;
  drawn.drawing = true;
  const draw = () => {
    if (!drawn.drawing) return;
    drawn.drawing = false;
    if (!drawn.live) return;
    // shown as it will be when whole, so a table does not sit there as bars and dashes
    drawn.live.replaceChildren();
    prose(drawn.live, drawn.liveText);
    follow();
  };
  requestAnimationFrame(draw);
  // where no frame comes, as for a window out of sight, it is drawn all the same
  setTimeout(draw, 100);
}

listen("ibexx-event", (message) => route(message, onEvent));
listen("ibexx-text", (message) => route(message, (payload) => onText(valueOf(payload))));
// another tab is at work in this folder: the message waits for it, and says so
listen("ibexx-waiting", (message) => route(message, () => {
  if (!turn) return;
  turn.waiting?.remove();
  turn.waiting = el("div", "saving", "Waiting for the other tab working in this folder");
  turn.box.append(turn.waiting);
  follow();
}));
// a save point under way: on a big folder it takes a while, and the turn says so meanwhile
listen("ibexx-saving", (message) => route(message, (payload) => {
  if (!turn) return;
  turn.waiting?.remove();
  turn.saving?.remove();
  turn.saving = null;
  if (!valueOf(payload)) return;
  turn.saving = el("div", "saving", "Making a save point…");
  turn.box.append(turn.saving);
  follow();
}));

// closing while the agent works: the engine holds the close and asks here
listen("ibexx-close-asked", () => {
  $("closing").hidden = false;
  $("closing-keep").focus();
});
$("closing-keep").onclick = () => {
  $("closing").hidden = true;
  $("message").focus();
};
$("closing-go").onclick = () => invoke("close_anyway").catch(() => {});
document.addEventListener(
  "keydown",
  (event) => {
    if ($("closing").hidden || event.key !== "Escape") return;
    event.preventDefault();
    event.stopImmediatePropagation();
    $("closing-keep").click();
  },
  true,
);
listen("ibexx-status", (message) =>
  route(message, (payload) => {
    // a plan was laid out in this turn: after a planning turn that is what "Start the work" starts
    if (turn && payload?.steps?.length) turn.laidOut = true;
    onStatus(payload);
  }),
);
listen("ibexx-text-restart", (message) =>
  route(message, () => {
    turn?.live?.remove();
    if (turn) turn.live = null;
  }),
);
listen("ibexx-ask", (message) => route(message, onAsk));
listen("ibexx-finished", (message) => route(message, onFinished));
// raised as the work goes, drawn when the turn ends. a climb's tries are sessions of their own,
// and the engine raises none for them
listen("ibexx-flag", (message) =>
  route(message, (flag) => {
    if (turn && !turn.climb) turn.flags.push(flag);
  }),
);

// a click on Send is not taken before this moment
let sendAfter = 0;
$("go").onclick = () => {
  if (busy) return halt();
  if (Date.now() < sendAfter) return;
  send();
};
$("folder").onclick = folderMenu;
$("model-button").onclick = modelMenu;
$("panel-toggle").onclick = () => {
  const hidden = document.body.classList.toggle("no-panel");
  localStorage.setItem("panel", hidden ? "hidden" : "shown");
  // the side panel is basecamp: its button names it, and whether it is open is in aria-pressed
  $("panel-toggle").setAttribute("aria-pressed", String(!hidden));
};
for (const button of document.querySelectorAll("#parts .part[data-part]")) button.onclick = () => showPart(button.dataset.part);
$("customize").onclick = () => {
  const open = $("customize-menu").hidden;
  $("customize-menu").hidden = !open;
  $("customize").setAttribute("aria-expanded", String(open));
  if (open) showCustomize();
};
function closeCustomize() {
  $("customize-menu").hidden = true;
  $("customize").setAttribute("aria-expanded", "false");
}
// the path is the one the click took: a row redrawn by the click itself is no longer in the list
document.addEventListener("click", (event) => {
  const path = event.composedPath();
  if (!$("customize-menu").hidden && !path.includes($("customize-menu")) && !path.includes($("customize"))) closeCustomize();
});
document.addEventListener(
  "keydown",
  (event) => {
    if ($("customize-menu").hidden || event.key !== "Escape") return;
    event.preventDefault();
    event.stopImmediatePropagation();
    closeCustomize();
    $("customize").focus();
  },
  true,
);
placeParts();
$("restore").onclick = async () => {
  if (!chosen || busy || starting) return;
  if (armed !== chosen) {
    const save = all.saves.find((save) => save.id === chosen);
    armed = chosen;
    $("restore-text").textContent = "Put it back";
    $("restore-note").textContent = `This puts the whole folder back as it was at ${save ? save.when : "that save point"}. Files made since are removed. What is there now is kept as a save point first. Press again to do it.`;
    return;
  }
  const id = chosen;
  disarm();
  starting = true;
  try {
    $("restore-note").textContent = await invoke("restore", { tab: TAB, workspace: folder, id });
  } catch (problem) {
    $("restore-note").textContent = String(problem);
  } finally {
    starting = false;
  }
  // the folder was put back: what counts as changed is not what it was
  refreshFiles();
};
$("diff-close").onclick = closeDiff;
document.addEventListener("keydown", (event) => {
  // Esc closes the file on show, and does nothing else: a question under it is not answered
  // by the same press
  if (event.key === "Escape" && !$("diff").hidden) {
    closeDiff();
    event.stopImmediatePropagation();
  }
});
// the keys that reload a page. reloaded, the page forgets the session it shows while the
// engine keeps it, and the two no longer agree on what is on screen.
document.addEventListener(
  "keydown",
  (event) => {
    const reload = event.key === "F5" || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "r");
    if (reload) event.preventDefault();
  },
  true,
);
// the page's own menu offers Refresh. a text box keeps its menu, for paste, and so does a
// selection, for copy.
document.addEventListener("contextmenu", (event) => {
  const inText = event.target instanceof Element && event.target.closest("textarea, input, [contenteditable]");
  if (!inText && !String(window.getSelection() || "")) event.preventDefault();
});
// a screenshot pasted into the message box goes with the message, as a picture
$("message").addEventListener("paste", (event) => {
  const items = [...(event.clipboardData?.items || [])];
  // words on the clipboard are what the person means to paste, also when a picture of them
  // came along, as with cells copied from a spreadsheet: the picture kept the words out
  if (items.some((item) => item.kind === "string" && item.type === "text/plain")) return;
  const pictures = items.filter((item) => item.kind === "file" && item.type.startsWith("image/"));
  // only the kinds a model takes. another kind showed its thumbnail and was refused on
  // sending, with the message already drawn as said.
  const taken = ["image/png", "image/jpeg", "image/gif", "image/webp"];
  if (pictures.some((item) => !taken.includes(item.type))) {
    $("state").textContent = "That kind of picture cannot be sent: PNG, JPEG, GIF or WebP";
  }
  const files = pictures
    .filter((item) => taken.includes(item.type))
    .map((item) => item.getAsFile())
    .filter(Boolean);
  if (pictures.length) event.preventDefault();
  if (!files.length) return;
  // the picture itself, not the name of its file typed into the box
  for (const file of files) {
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      const data = url.slice(url.indexOf(",") + 1);
      if (pasted.length >= MAX_PICTURES) {
        $("state").textContent = `At most ${MAX_PICTURES} pictures go with one message`;
      } else if (data.length > MAX_PICTURE_CHARS) {
        $("state").textContent = "That picture is too large for a model: 7 MB at most";
      } else {
        pasted.push({ url, data });
        showPasted();
        if (busy) $("state").textContent = "The picture goes with your next message, not with a note";
      }
    };
    reader.readAsDataURL(file);
  }
});
$("message").addEventListener("keydown", (event) => {
  // a letter is being composed (Korean, Japanese, Chinese input): its Enter picks the letter,
  // and is not the Enter that sends
  if (event.isComposing || event.keyCode === 229) return;
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    send();
  }
  // the one key that leaves the message box for a question that waits
  if (event.key === "Tab" && !event.shiftKey && asked) {
    event.preventDefault();
    asked.buttons[0]?.focus();
  }
});
document.addEventListener("keydown", (event) => {
  // a question behind the setup card waits for the card to close, and one under the large map
  // for the map to close: a number pressed there is not an answer
  if (!asked || setup || !$("prefs").hidden || !$("map-large").hidden) return;
  // a key pressed in a text box is text, never an answer. a note such as "use port 2" allowed the
  // network for the whole conversation, because its 2 was taken as the second choice.
  if (event.target instanceof Element && event.target.closest("textarea, input, select, [contenteditable]")) return;
  // a key still held from the question before is that press, not an answer to this one
  if (event.repeat) return;
  if (!answerable()) {
    // Enter on the button in focus would be a click: not yet
    if (event.key === "Enter" || event.key === " ") event.preventDefault();
    return;
  }
  if (event.key === "Escape") invoke("answer", { tab: TAB, id: asked.id, allow: false, always: false, effect: asked.effect });
  if (["1", "2", "3", "4"].includes(event.key)) asked.buttons[Number(event.key) - 1]?.click();
});
$("skills-keep").onclick = async () => {
  const on = [...$("skills-rows").querySelectorAll('.skill-switch[aria-pressed="true"]')].map((button) => button.dataset.word);
  const rest = ($("skills").dataset.rest || "").split(" ").filter(Boolean);
  try {
    await invoke("keep_skills", { sources: [...rest, ...on] });
  } catch (problem) {
    // said in the box, which stays: a choice that was not kept must not look kept
    const note = $("skills").querySelector(".problem") || $("skills").appendChild(el("div", "problem"));
    note.textContent = `The choice was not kept: ${problem}`;
    return;
  }
  $("skills").hidden = true;
  showSkills(false);
};
$("p-skills").onclick = () => {
  if ($("skills").hidden) showSkills(true);
  else $("skills").hidden = true;
};
$("model").value = localStorage.getItem("model") || $("model").value;
$("model").onchange = () => {
  localStorage.setItem("model", $("model").value);
  showModel();
  // a new session's card names the model
  if (transcript.querySelector("#empty")) fillEmpty(transcript.querySelector("#empty"));
};
showModel();

// whether the agent has a browser. switched in Settings, with the other things the agent can
// be given: under the message box it was a mark with no name. off closes the browser; on takes
// effect with the next message. refused, it throws, and Settings says why beside the switches.
let browserOn = false;
async function setBrowser(on) {
  await invoke("browser", { on });
  browserOn = on;
  localStorage.setItem("browser", on ? "on" : "off");
  // a yes to the network was given before there was a browser to drive. the engine asks again.
  if (on) showGate("network", false);
}
// ------------------------------------------------------------ modes
// how the next message is worked on. one at a time, picked from one button under the message
// box: four buttons in a row there, and a form for a climb, were more than the row could hold.
// what a mode needs is on one line under the message: the checks for until done, the command
// that scores a climb.
const MODES = {
  chat: { name: "Chat", glyph: "i-say", sub: "", title: "The agent answers and does what you ask" },
  // a plan changes nothing, so there is nothing to check
  plan: { name: "Plan", glyph: "i-map", sub: "reads first", title: "The agent only reads until you start the work" },
  until: { name: "Until done", glyph: "i-summit", sub: "until the checks pass", title: "Keeps going until the checks pass and a reviewer agrees" },
  climb: { name: "Climb", glyph: "i-climb", sub: "keeps what scores better", title: "Tries one change at a time and keeps it only if the score improves" },
};
function setMode(next) {
  mode = MODES[next] ? next : "chat";
  $("mode-name").textContent = MODES[mode].name;
  $("mode-icon").setAttribute("href", `#${MODES[mode].glyph}`);
  // any mode but chat is marked on the button, so a message is not sent into it unnoticed
  $("mode-button").classList.toggle("on", mode !== "chat");
  $("until-line").hidden = mode !== "until";
  $("climb-line").hidden = mode !== "climb";
  showClimbExtra($("climb-more").getAttribute("aria-expanded") === "true");
  $("climb-problem").textContent = "";
  showGo();
}
// the rest of what a climb can be given: behind the arrow until it is wanted
function showClimbExtra(open) {
  $("climb-more").setAttribute("aria-expanded", String(open));
  $("climb-extra").hidden = mode !== "climb" || !open;
}
function modeMenu() {
  showMenu(
    $("mode-button"),
    $("mode-menu"),
    Object.entries(MODES).map(([key, one]) => ({
      glyph: one.glyph,
      words: one.name,
      sub: one.sub,
      title: one.title,
      current: key === mode,
      act: () => {
        setMode(key);
        // a climb is scored by a command: that is asked for first
        (key === "climb" && !$("climb-score").value.trim() ? $("climb-score") : $("message")).focus();
      },
    })),
  );
}
$("mode-button").onclick = modeMenu;
$("climb-more").onclick = () => showClimbExtra($("climb-more").getAttribute("aria-expanded") !== "true");
// Enter on a mode's line goes back to the message, where the next Enter sends. Esc leaves the
// mode, and what was typed on the line is there when it is picked again
for (const line of ["until-line", "climb-line", "climb-extra"]) {
  $(line).onkeydown = (event) => {
    if (event.key !== "Enter" && event.key !== "Escape") return;
    if (!(event.target instanceof HTMLInputElement)) return;
    event.preventDefault();
    if (event.key === "Escape") setMode("chat");
    $("message").focus();
  };
}
// one that cannot start now is off, and Settings says why when it is switched on there
if (localStorage.getItem("browser") === "on") setBrowser(true).catch(() => {});
// the tool servers of the settings file: one starting, or what went wrong. empty when all is well.
listen("ibexx-servers", (message) => {
  if (message.payload) $("state").textContent = message.payload;
  else if (busy) $("state").textContent = "Working";
});
listen("ibexx-browser", (message) => {
  if (message.payload === "starting") $("state").textContent = "Starting the browser";
  else if (busy) $("state").textContent = "Working";
});

// the window's own buttons. on Windows the system draws no title bar for this window: the bar
// with the name is the window's bar, dragged by its empty parts, and these three buttons end
// it. on a Mac the system's buttons are drawn over the bar, and on Linux the system's bar
// stays, so the three are left out there.
function frameBar(system) {
  const own = system === "windows" && !!window.__TAURI__?.window;
  document.body.classList.toggle("mac", system === "mac");
  document.querySelector(".frame.top").classList.toggle("own-buttons", own);
  $("window-buttons").hidden = !own;
  if (!own) return;
  const appWindow = window.__TAURI__.window.getCurrentWindow();
  $("win-min").onclick = () => appWindow.minimize();
  $("win-max").onclick = () => appWindow.toggleMaximize();
  $("win-close").onclick = () => appWindow.close();
  // the middle button says what it will do: fill the screen, or go back to a window
  const show = async () => {
    const full = await appWindow.isMaximized();
    $("win-max-icon").setAttribute("href", full ? "#i-win-restore" : "#i-win-max");
    $("win-max").title = full ? "Restore" : "Maximize";
  };
  appWindow.onResized?.(show);
  show();
}
frameBar(/Windows/i.test(navigator.userAgent) ? "windows" : /Macintosh|Mac OS X/i.test(navigator.userAgent) ? "mac" : "linux");

// ------------------------------------------------------------ providers and their models

// what each provider is called on the card, and where a key for it is got
const PROVIDERS = {
  anthropic: { key: "Paste your Anthropic API key", kept: "Kept. Paste another to replace it", get: "https://console.anthropic.com/settings/keys" },
  chatgpt: {},
  gemini: { key: "Paste your Gemini API key", kept: "Kept. Paste another to replace it", get: "https://aistudio.google.com/apikey" },
  other: { key: "API key", kept: "Kept. Paste another to replace it" },
};
// the providers as the engine last said: which are connected, and the models each listed
let connections = [];
// a model in the list goes by its name for Anthropic, and as provider:name for the others
const modelValue = (provider, id) => (provider === "anthropic" ? id : `${provider}:${id}`);
const providerOf = (value) => (value.includes(":") ? value.slice(0, value.indexOf(":")) : "anthropic");

// the model list: the models of every provider connected. with none connected, none: a model
// shown before there is a key to run it would say it is ready when it is not
function showModels() {
  const shown = connections.filter((one) => one.connected && one.models.length);
  const select = $("model");
  if (!shown.length) {
    select.replaceChildren();
    showModel();
    return;
  }
  const kept = localStorage.getItem("model") || select.value;
  select.replaceChildren();
  for (const one of shown) {
    for (const [id, name] of one.models) {
      const option = el("option", "", name);
      option.value = modelValue(one.provider, id);
      option.dataset.provider = one.provider;
      select.append(option);
    }
  }
  if ([...select.options].some((option) => option.value === kept)) select.value = kept;
  showModel();
}
async function loadConnections() {
  const list = await invoke("connections").catch(() => null);
  if (!Array.isArray(list)) return;
  connections = list;
  showModels();
}

// ------------------------------------------------------------ connecting a model

// the card over the window that connects a model: from the model menu, from the model button
// while none is connected, from the home screen for a sign-in or an address, and after a key the
// provider refused
function openSetup(note = "", provider = null) {
  setup = { provider: provider || providerOf($("model").value), models: {}, signing: false, page: null };
  $("setup").hidden = false;
  $("setup-next").disabled = false;
  showProvider(setup.provider);
  if (note) said(note, "problem");
  ($("setup-key").hidden ? $("setup-next") : $("setup-key")).focus();
}
function closeSetup() {
  $("setup").hidden = true;
  setup = null;
  if (atHome()) return fillHome();
  $("message").focus();
  showSkills(false);
}

// ---------------------------------------------------------------- settings
// what the person would otherwise open the settings file for. a switch is kept the moment it is
// flipped; the lists are kept with Done, and a list that cannot be kept says why and stays open.
let prefs = null;
// a switch's name, one sentence on what it does, and what a test of it found. the sentence is
// behind an (i), not beside the switch. a number is here only if a run in the test diary
// (benchmarks/rig/PREREG.md) gave it: tests F and F2, L, L2, D. nothing measured, nothing said.
const PREFS = [
  [
    "topo",
    "Code map",
    "A graph of your code: every file is a point, joined to the files it imports and ranked by how much of the rest leans on it. The agent reads it to find where things are defined and used.",
    "Small model: about 15% cheaper to find files. Large model: no change.",
    { key: "topo_files", unit: "files", command: "set_topo_files", arg: "files", always: true },
  ],
  ["diagnostics", "Check edits", "After each edit, your language server tells the agent what broke.", "Small model, Python: 33 of 60 bugs fixed with it, 35 without. No gain shown."],
  ["shorten", "Shorten long conversations", "Past this many tokens, old tool output is dropped to keep going.", "", { key: "shorten_at", unit: "tokens", command: "set_shorten_at", arg: "tokens" }],
  ["delegate", "Editing helpers", "The agent can hand a change to a second agent.", "A small model never used one in 60 test runs."],
  ["scripting", "Script tool", "The agent can make many tool calls from one Python script.", "A small model used it in 3 of 60 test runs."],
  ["lookup", "Name lookup", "The agent can ask your language server where a name is defined and used.", "A small model never called it in 60 test runs."],
  ["browser", "Browser", "The agent can open web pages, click and type.", ""],
];
// the fifth of a row is a figure the switch goes by, kept the moment it is typed: `always` where
// it counts whichever way the switch stands, as the map's size does for the helpers and the picture
// the code map has three states and its switch two: where the settings file says nothing, the
// main agent works without it and the helpers that look things up have it. said in the (i),
// and only while it is so: the switch alone read "off" while the helpers used the map.
const stateOf = (name, now) => (name === "topo" && !now.topo && now.topo_helpers ? "Off here. Helpers still use it." : "");
// where the marker of a switch stands: the third state has a place of its own, between the two
const placeOf = (name, now) => (now[name] ? "on" : stateOf(name, now) ? "part" : "off");
// a name that needs a sentence carries an (i): the sentence shows on hover and on focus, and a
// click keeps it open. no line of explanation is always on the screen.
let tips = 0;
function info(about, says, measured) {
  const button = el("button", "info");
  button.type = "button";
  // the i of the name, in the face the name is set in: no ring round it
  button.textContent = "i";
  button.setAttribute("aria-label", `About ${about}`);
  button.setAttribute("aria-expanded", "false");
  const tip = el("span", "tip");
  tip.id = `tip-${++tips}`;
  tip.setAttribute("role", "tooltip");
  tip.append(el("span", "says", says));
  if (measured) tip.append(el("span", "measured", measured));
  button.setAttribute("aria-describedby", tip.id);
  return [button, tip];
}
const tipOf = (button) => (button.nextElementSibling?.classList.contains("tip") ? button.nextElementSibling : null);
// on the screen now: not one whose card is closed
const tipShown = (button) => !!tipOf(button)?.getClientRects().length;
function closeTips(within) {
  for (const button of (within || document).querySelectorAll('.info[aria-expanded="true"]')) button.setAttribute("aria-expanded", "false");
}
// a tip opens under its (i). where the card it is in would cut it off there, and there is
// room over the (i), it opens over it
function placeTip(button) {
  const tip = tipOf(button);
  if (!tip) return;
  tip.classList.remove("up");
  if (!tipShown(button)) return;
  let frame = button.parentElement;
  while (frame && !/auto|scroll|hidden/.test(getComputedStyle(frame).overflowY)) frame = frame.parentElement;
  const edge = frame ? frame.getBoundingClientRect() : { top: 0, bottom: innerHeight };
  const [top, bottom] = [Math.max(edge.top, 0), Math.min(edge.bottom, innerHeight)];
  const at = tip.getBoundingClientRect();
  if (at.bottom > bottom && button.getBoundingClientRect().top - top > at.height + 8) tip.classList.add("up");
  // the peak on the note's edge stands under the i it belongs to
  tip.style.setProperty("--at", `${Math.round(button.getBoundingClientRect().left + button.offsetWidth / 2 - tip.getBoundingClientRect().left)}px`);
}
// one (i) open at a time; a click anywhere else closes it
document.addEventListener("click", (event) => {
  const button = event.target.closest?.(".info");
  const open = button && button.getAttribute("aria-expanded") !== "true";
  closeTips();
  if (!button) return;
  button.classList.remove("shut");
  button.setAttribute("aria-expanded", String(open));
  placeTip(button);
});
for (const shows of ["mouseover", "focusin"]) {
  document.addEventListener(shows, (event) => {
    const button = event.target.closest?.(".info");
    if (button) placeTip(button);
  });
}
// Esc closes a tip that is showing and nothing else: the card under it stays, with what was
// typed in it. taken before any other key handler, as a menu's Esc is. a tip shown by the
// pointer or by focus stays shut until either leaves
window.addEventListener(
  "keydown",
  (event) => {
    if (event.key !== "Escape") return;
    const showing = [...document.querySelectorAll(".info")].filter(tipShown);
    if (!showing.length) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    for (const button of showing) {
      button.setAttribute("aria-expanded", "false");
      button.classList.add("shut");
    }
  },
  true,
);
for (const leaves of ["mouseout", "focusout"]) {
  document.addEventListener(leaves, (event) => {
    const button = event.target.closest?.(".info");
    // off the (i) itself, not from its picture to its edge
    if (button && !button.contains(event.relatedTarget)) button.classList.remove("shut");
  });
}
function prefsSaid(text, kind) {
  $("prefs-said").textContent = text;
  $("prefs-said").className = kind || "";
}
function serverRow(server) {
  const row = el("div", "prefs-server");
  const field = (cls, value, placeholder, label) => {
    const input = el("input", `setup-field ${cls}`);
    input.value = value;
    input.placeholder = placeholder;
    input.spellcheck = false;
    input.autocomplete = "off";
    input.setAttribute("aria-label", label);
    return input;
  };
  const [header, value] = server.headers[0] || ["", ""];
  // one header is shown. a server kept with more, by hand in the file, keeps the rest as they are
  row.more = server.headers.slice(1);
  const remove = el("button", "remove");
  remove.append(icon("i-cross", "small"));
  remove.title = "Remove this server";
  remove.setAttribute("aria-label", "Remove this server");
  remove.onclick = () => row.remove();
  row.append(
    field("name", server.name, "name", "Name"),
    field("target", server.target, "command or https://address", "Command or address"),
    field("header", header ? `${header}: ${value}` : "", "Authorization: Bearer ${TOKEN}", "Header, for a server at an address"),
    remove,
  );
  return row;
}
function drawPrefs(now) {
  // the browser is this window's own to switch. the rest is what the settings file says
  prefs = now = { ...now, browser: browserOn };
  const rows = $("prefs-switches");
  rows.replaceChildren();
  for (const [name, what, says, measured, amount] of PREFS) {
    const row = el("div", "setup-row pref");
    const flip = el("button", "switch");
    flip.type = "button";
    flip.setAttribute("role", "switch");
    flip.setAttribute("aria-label", what);
    flip.setAttribute("aria-checked", String(!!now[name]));
    flip.dataset.at = placeOf(name, now);
    const [about, tip] = info(what, says, measured);
    tip.append(el("span", "state", stateOf(name, now)));
    row.append(el("span", "what", what), about, tip);
    if (amount) {
      const holder = el("label", "amount");
      const field = el("input");
      field.type = "text";
      field.inputMode = "numeric";
      field.autocomplete = "off";
      field.setAttribute("aria-label", `${what}: ${amount.unit}`);
      field.value = thousands(now[amount.key]);
      field.onchange = async () => {
        const typed = Number(field.value.replace(/\D/g, ""));
        try {
          if (typed && typed !== prefs[amount.key]) {
            drawSwitches(await invoke(amount.command, { [amount.arg]: typed }));
            prefsSaid("Counts from your next message.", "ok");
          }
        } catch (problem) {
          prefsSaid(String(problem), "problem");
        }
        field.value = thousands(prefs[amount.key]);
      };
      field.onkeydown = (event) => {
        if (event.key === "Enter") field.blur();
      };
      holder.append(field, el("span", "", amount.unit));
      // always there, so the switch keeps its place at the end of the row. while the switch
      // is off the figure counts for nothing, and is greyed and not to be typed in
      field.disabled = !(amount.always || now[name]);
      holder.classList.toggle("off", field.disabled);
      row.append(holder);
    }
    row.append(flip);
    // the whole row flips the switch, as it did. the (i), what it says and a figure do not
    row.onclick = async (event) => {
      if (event.target.closest(".info, .tip, .amount")) return;
      try {
        const on = flip.getAttribute("aria-checked") !== "true";
        if (name === "browser") {
          await setBrowser(on);
          drawSwitches(prefs);
        } else drawSwitches(await invoke("set_pref", { name, on }));
        prefsSaid("Counts from your next message.", "ok");
      } catch (problem) {
        prefsSaid(String(problem), "problem");
      }
    };
    rows.append(row);
  }
  showFallback(now);
  $("prefs-servers").replaceChildren(...now.servers.map(serverRow));
}
// the fallback models: picked from the models of what is connected, tried in the order picked.
// kept the moment one is picked, as a switch is
function showFallback(now) {
  $("prefs-fallback-name").textContent = now.fallback.length ? now.fallback.map(modelName).join(", ") : "None";
}
async function keepFallback(models) {
  try {
    prefs = await invoke("set_fallback", { models });
    showFallback(prefs);
    prefsSaid("Counts from your next message.", "ok");
  } catch (problem) {
    prefsSaid(String(problem), "problem");
  }
}
function fallbackMenu() {
  const chosen = prefs?.fallback || [];
  const known = [...$("model").options].map((option) => option.value);
  // one kept by hand that no connected provider lists stays on the list, so it can be taken off
  const ids = [...known, ...chosen.filter((id) => !known.includes(id))];
  const items = [{ glyph: chosen.length ? "i-cross" : "i-check", words: "None", current: !chosen.length, act: () => keepFallback([]) }, null];
  for (const id of ids) {
    const at = chosen.indexOf(id);
    items.push({
      glyph: at >= 0 ? "i-check" : "i-model",
      words: modelName(id),
      // which is tried first, where more than one is picked
      sub: at >= 0 && chosen.length > 1 ? String(at + 1) : "",
      current: at >= 0,
      act: () => keepFallback(at >= 0 ? chosen.filter((one) => one !== id) : [...chosen, id]),
    });
  }
  showMenu($("prefs-fallback"), $("prefs-fallback-menu"), items);
}
// only the switches: a list being typed in is left as the person has it
function drawSwitches(now) {
  prefs = now = { ...now, browser: browserOn };
  [...$("prefs-switches").children].forEach((row, at) => {
    const [name, , , , amount] = PREFS[at];
    row.querySelector(".switch").setAttribute("aria-checked", String(!!now[name]));
    row.querySelector(".switch").dataset.at = placeOf(name, now);
    row.querySelector(".state").textContent = stateOf(name, now);
    if (!amount) return;
    const holder = row.querySelector(".amount");
    holder.querySelector("input").disabled = !(amount.always || now[name]);
    holder.classList.toggle("off", holder.querySelector("input").disabled);
    // a figure being typed is left as the person has it
    if (document.activeElement !== holder.querySelector("input")) holder.querySelector("input").value = thousands(now[amount.key]);
  });
}
async function openPrefs() {
  if (setup || !$("prefs").hidden) return;
  try {
    drawPrefs(await invoke("prefs"));
  } catch (problem) {
    // a settings file that does not read: said, with the way to it, and nothing shown as if it did
    drawPrefs({ topo: false, diagnostics: false, shorten: false, delegate: false, scripting: false, lookup: false, shorten_at: 500000, topo_files: 20000, fallback: [], servers: [], file: "" });
    prefsSaid(String(problem), "problem");
    $("prefs").hidden = false;
    return;
  }
  prefsSaid("");
  $("prefs").hidden = false;
  $("prefs-switches").querySelector(".switch")?.focus();
}
function closePrefs() {
  $("prefs").hidden = true;
  // an (i) left open would be open still when the card is next shown
  closeTips($("prefs"));
  prefs = null;
  if (!atHome()) $("message").focus();
}
// the lists as typed: one header at most for a server, written `Name: value`
function typedServers() {
  return [...$("prefs-servers").children]
    .map((row) => {
      const [name, target, header] = [...row.querySelectorAll("input")].map((input) => input.value.trim());
      const at = header.indexOf(":");
      const headers = header ? [[at < 0 ? header : header.slice(0, at).trim(), at < 0 ? "" : header.slice(at + 1).trim()]] : [];
      return { name, target, headers: [...headers, ...(row.more || [])] };
    })
    .filter((server) => server.name || server.target || server.headers.length);
}
$("prefs-open").onclick = openPrefs;
$("prefs-fallback").onclick = fallbackMenu;
$("prefs-add").onclick = () => {
  const row = serverRow({ name: "", target: "", headers: [] });
  $("prefs-servers").append(row);
  row.querySelector("input").focus();
};
$("prefs-file").onclick = () =>
  prefs?.file && invoke("show_folder", { path: prefs.file.replace(/[\\/][^\\/]*$/, "") }).catch((problem) => prefsSaid(String(problem), "problem"));
$("prefs-done").onclick = async () => {
  try {
    await invoke("set_servers", { servers: typedServers() });
    closePrefs();
  } catch (problem) {
    prefsSaid(String(problem), "problem");
  }
};
document.addEventListener(
  "keydown",
  (event) => {
    const mod = SYSTEM === "mac" ? event.metaKey : event.ctrlKey;
    if (mod && event.key === "," && !event.altKey && !event.shiftKey) {
      event.preventDefault();
      openPrefs();
      return;
    }
    if ($("prefs").hidden) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopImmediatePropagation();
      closePrefs();
    }
  },
  true,
);

// ---------------------------------------------------------------- keys for the panel and the files
// Alt and a number: that part of Basecamp, counted as its tabs stand. Ctrl+D: what changed in the
// file changed last; again, the one before it.
document.addEventListener("keydown", (event) => {
  if (atHome() || setup || !$("prefs").hidden) return;
  if (event.target instanceof Element && event.target.closest("textarea, input, select, [contenteditable]") && !(event.altKey || event.ctrlKey || event.metaKey)) return;
  const mod = SYSTEM === "mac" ? event.metaKey : event.ctrlKey;
  if (event.altKey && !mod && !event.shiftKey && /^[1-9]$/.test(event.key)) {
    const parts = [...document.querySelectorAll("#parts .part[data-part]")].filter((part) => !part.hidden);
    const part = parts[Number(event.key) - 1];
    if (!part) return;
    event.preventDefault();
    if (document.body.classList.contains("no-panel")) $("panel-toggle").click();
    showPart(part.dataset.part);
    return;
  }
  if (mod && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "d") {
    const files = [...all.files];
    if (!files.length) return;
    event.preventDefault();
    const at = files.indexOf(diffOf);
    showDiff(files[at < 0 ? files.length - 1 : (at + files.length - 1) % files.length]);
  }
});

function said(text, kind) {
  $("setup-said").textContent = text;
  $("setup-said").className = kind || "";
}
function showProvider(provider) {
  setup.provider = provider;
  const about = PROVIDERS[provider];
  const one = connections.find((each) => each.provider === provider) || {};
  for (const row of document.querySelectorAll(".setup-row")) row.setAttribute("aria-checked", String(row.dataset.provider === provider));
  const keyed = provider !== "chatgpt";
  $("setup-key").hidden = !keyed;
  $("setup-key").value = "";
  $("setup-key").placeholder = (one.connected && one.from === "saved" ? about.kept : about.key) || "";
  $("setup-url").hidden = provider !== "other";
  $("setup-url").value = one.url || "";
  $("setup-sign-in").hidden = keyed;
  $("setup-sign-in").disabled = setup.signing;
  $("setup-get").hidden = !about.get;
  $("setup-get").textContent = "Get a key";
  // a key in the environment and none kept: one click checks and uses it
  const fromEnvironment = one.found && one.from === "environment";
  $("setup-use").hidden = !fromEnvironment;
  if (setup.models[provider]) said(`Connected · ${count(setup.models[provider].length, "model")}`, "ok");
  else if (fromEnvironment) said(`Found ${one.found} in your environment`);
  else if (one.connected) said(provider === "chatgpt" && one.from ? `Signed in as ${one.from}` : "Connected", "ok");
  else said("");
  showSetupModels(provider, setup.models[provider] || (one.connected ? one.models || [] : []));
}
const count = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
function showSetupModels(provider, models) {
  const select = $("setup-model");
  select.replaceChildren();
  for (const [id, name] of models) {
    const option = el("option", "", name);
    option.value = modelValue(provider, id);
    select.append(option);
  }
  $("setup-model-row").hidden = !models.length;
  if ([...select.options].some((option) => option.value === $("model").value)) select.value = $("model").value;
}
for (const row of document.querySelectorAll(".setup-row")) row.onclick = () => showProvider(row.dataset.provider);
$("setup-get").onclick = () => {
  const page = setup?.provider === "chatgpt" ? setup.page : PROVIDERS[setup?.provider]?.get;
  if (page) invoke("open_link", { url: page }).catch((problem) => said(String(problem), "problem"));
};
$("setup-use").onclick = () => checkProvider(true);
for (const field of [$("setup-key"), $("setup-url")]) {
  field.onkeydown = (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    setupNext();
  };
}

// a key is checked by asking the provider for its models: one it refuses gets none, and says so
// here, before the first message rather than after it
async function checkProvider(useKept) {
  const provider = setup.provider;
  const key = $("setup-key").value.trim();
  if (!key && !useKept && provider !== "other") return false;
  said("Checking…");
  try {
    const models = await invoke("connect", { provider, key: key || null, url: provider === "other" ? $("setup-url").value.trim() : null });
    if (setup?.provider !== provider) return false;
    setup.models[provider] = models;
    $("setup-key").value = "";
    $("setup-use").hidden = true;
    said(`${provider === "other" ? "Connected" : "Key works"} · ${count(models.length, "model")}`, "ok");
    showSetupModels(provider, models);
    await loadConnections();
    return true;
  } catch (problem) {
    if (setup?.provider === provider) said(String(problem), "problem");
    return false;
  }
}
$("setup-sign-in").onclick = async () => {
  if (!setup || setup.signing) return;
  const now = setup;
  now.signing = true;
  $("setup-sign-in").disabled = true;
  said("Continue in your browser. Waiting for you to finish there…");
  try {
    const signed = await invoke("sign_in_chatgpt");
    now.models.chatgpt = signed.models;
    await loadConnections();
    if (setup === now && now.provider === "chatgpt") {
      said(`Signed in${signed.email ? " as " + signed.email : ""} · ${count(signed.models.length, "model")}`, "ok");
      showSetupModels("chatgpt", signed.models);
    }
  } catch (problem) {
    if (setup === now && now.provider === "chatgpt") said(String(problem), "problem");
  } finally {
    now.signing = false;
    if (setup === now) $("setup-sign-in").disabled = false;
  }
};
// the sign-in page, for when no browser opened by itself
listen("ibexx-sign-in", (message) => {
  if (!setup?.signing) return;
  setup.page = message.payload;
  if (setup.provider !== "chatgpt") return;
  $("setup-get").textContent = "Open the page again";
  $("setup-get").hidden = false;
});

async function setupNext() {
  if (!setup || $("setup-next").disabled) return;
  const now = setup;
  // a key or an address typed and not checked yet is checked first; one refused keeps the card
  const typed = $("setup-key").value.trim() || (now.provider === "other" && $("setup-url").value.trim() && !now.models.other);
  if (typed) {
    $("setup-next").disabled = true;
    const took = await checkProvider(false);
    if (setup === now) $("setup-next").disabled = false;
    if (!took || setup !== now) return;
  }
  const chosen = $("setup-model").value;
  if (chosen && [...$("model").options].some((option) => option.value === chosen)) {
    $("model").value = chosen;
    $("model").dispatchEvent(new Event("change", { bubbles: true }));
  }
  closeSetup();
}
$("setup-next").onclick = setupNext;
// Esc closes the card, before any other key handler takes it: behind the card, Esc would decline
// a question nobody can see
document.addEventListener(
  "keydown",
  (event) => {
    if (!setup || openMenu || event.key !== "Escape") return;
    event.preventDefault();
    event.stopImmediatePropagation();
    closeSetup();
  },
  true,
);

// ------------------------------------------------------------ home

// the home screen, at the start: the key while no model is connected, the last session, a folder
// to open and the folders worked in before. the chat comes once a folder or a session is open.
const atHome = () => document.body.classList.contains("at-home");
function showHome() {
  document.body.classList.add("at-home");
  $("home").hidden = false;
  fillHome();
}
function leaveHome() {
  if (!atHome()) return;
  closeMenu();
  document.body.classList.remove("at-home");
  $("home").hidden = true;
  $("message").focus();
}
// what the key on the home screen is for. a ChatGPT sign-in and an address of one's own are done
// on the card that connects a model
const PROVIDER_NAMES = { anthropic: "Anthropic", chatgpt: "ChatGPT", gemini: "Gemini", other: "Other" };
let homeProvider = "anthropic";
function homeSaid(text, kind) {
  $("home-said").hidden = !text;
  $("home-said").textContent = text;
  $("home-said").className = kind ? `home-said ${kind}` : "home-said";
}
// the keys that go with a row of the home screen, written the way this system writes them
const MOD = SYSTEM === "mac" ? "⌘" : "Ctrl+";
// the folders numbered with a key each, as many as fit in a hand
const NUMBERED = 5;
// sessions shown from all the folders worked in, the latest first
const HOME_SESSIONS = 5;
async function fillHome() {
  const connected = connections.some((one) => one.connected);
  $("home-key").hidden = connected;
  $("home-provider-name").textContent = PROVIDER_NAMES[homeProvider];
  $("home-get").hidden = !PROVIDERS[homeProvider].get;
  // with a model connected, the one in use, and the way to another
  $("home-model").hidden = !connected || !$("model").value;
  $("home-model-name").textContent = modelName($("model").value);
  $("home-open-keys").textContent = `${MOD}O`;
  const folders = recentFolders();
  $("home-title").textContent = folders.length ? "Welcome back" : "Welcome";
  $("home-recent").hidden = !folders.length;
  const list = $("home-folders");
  list.replaceChildren();
  folders.forEach((one, at) => {
    const button = el("button");
    button.title = one;
    button.append(icon("i-folder"), el("span", "f", fileName(one)), el("span", "p", tail(above(one))));
    if (at < NUMBERED) button.append(el("kbd", "", `${MOD}${at + 1}`));
    button.onclick = () => homeFolder(one);
    const item = el("li");
    item.append(button);
    list.append(item);
  });
  // the person's own sessions of every folder on the list, the one worked in last first. one that
  // came with a folder is not theirs to carry on from here.
  const asked = await Promise.all(
    folders.map(async (one) => {
      const past = await invoke("sessions", { workspace: one }).catch(() => []);
      return (Array.isArray(past) ? past : []).filter((session) => session.ours !== false).map((session) => ({ ...session, folder: one }));
    }),
  );
  const sessions = asked
    .flat()
    .sort((a, b) => (b.last_ms || 0) - (a.last_ms || 0))
    .slice(0, HOME_SESSIONS);
  $("home-sessions-part").hidden = !sessions.length;
  const shown = $("home-sessions");
  shown.replaceChildren();
  for (const session of sessions) {
    const button = el("button");
    button.title = `${session.first}\n${session.folder}`;
    button.append(icon("i-note"), el("span", "f", session.first), el("span", "p", `${fileName(session.folder)} · ${session.ago}`));
    button.onclick = async () => {
      await useFolder(session.folder);
      if (folder !== session.folder) return fillHome();
      await reopen(session.name);
      leaveHome();
    };
    const item = el("li");
    item.append(button);
    shown.append(item);
  }
}
// a folder from the home screen: the chat opens on it, in a new session. one that is gone is
// taken off the list, and the list shown again
async function homeFolder(path) {
  await useFolder(path);
  if (folder === path) leaveHome();
  else fillHome();
}
$("home-open").onclick = async () => {
  const picked = await chooseFolder();
  if (picked && folder === picked) leaveHome();
  else fillHome();
};
$("home-provider").onclick = () =>
  showMenu(
    $("home-provider"),
    $("home-provider-menu"),
    Object.entries(PROVIDER_NAMES).map(([provider, words]) => ({
      glyph: provider === homeProvider ? "i-check" : "i-model",
      words,
      current: provider === homeProvider,
      act: () => {
        if (!PROVIDERS[provider].key || provider === "other") return openSetup("", provider);
        homeProvider = provider;
        homeSaid("");
        fillHome();
        $("home-key-field").focus();
      },
    })),
  );
// on the home screen: the key to open a folder, and one for each numbered folder
document.addEventListener("keydown", (event) => {
  if (!atHome() || setup || openMenu || !(SYSTEM === "mac" ? event.metaKey : event.ctrlKey) || event.altKey || event.shiftKey) return;
  const at = Number(event.key);
  const folders = recentFolders();
  if (event.key.toLowerCase() === "o") $("home-open").click();
  else if (at >= 1 && at <= Math.min(NUMBERED, folders.length)) homeFolder(folders[at - 1]);
  else return;
  event.preventDefault();
});
$("home-model").onclick = () => openSetup();
$("home-get").onclick = () => invoke("open_link", { url: PROVIDERS[homeProvider].get }).catch((problem) => homeSaid(String(problem), "problem"));
// a key is checked by asking the provider for its models, as on the card
$("home-key-field").onkeydown = async (event) => {
  if (event.key !== "Enter") return;
  event.preventDefault();
  const key = $("home-key-field").value.trim();
  if (!key) return;
  const provider = homeProvider;
  homeSaid("Checking…");
  try {
    const models = await invoke("connect", { provider, key, url: null });
    $("home-key-field").value = "";
    await loadConnections();
    homeSaid(`Key works · ${count(models.length, "model")}`, "ok");
    fillHome();
  } catch (problem) {
    homeSaid(String(problem), "problem");
  }
};
let appVersion = "";
window.__TAURI__.app
  ?.getVersion?.()
  .then((version) => {
    appVersion = version;
    $("home-version").textContent = `v${version}`;
  })
  .catch(() => {});

// feedback: the project's form on GitHub, with the version and the system filled in. nothing
// else of the person's goes into the address: no folder, no session, no model
const FEEDBACK = "https://github.com/aykk/ibexx/issues/new";
function feedbackAddress() {
  const page = new URL(FEEDBACK);
  page.searchParams.set("template", "feedback.yml");
  if (appVersion) page.searchParams.set("version", appVersion);
  const agent = navigator.userAgent;
  const system = /Windows/.test(agent) ? "Windows" : /Mac OS X|Macintosh/.test(agent) ? "macOS" : /Linux/.test(agent) ? "Linux" : "";
  if (system) page.searchParams.set("system", system);
  return page.href;
}
$("feedback").onclick = () => invoke("open_link", { url: feedbackAddress() }).catch((problem) => ($("state").textContent = String(problem)));

// ------------------------------------------------------------ updates

// a newer release, looked for a little after the window opens and every six hours. its card
// comes once for each version; the button stays until the release is put in. the engine
// checks the release's signature, installs it and starts the new app.
const RELEASES = "https://github.com/aykk/ibexx/releases/tag/v";
let offered = null;
let installing = false;
async function lookForUpdate() {
  let offer;
  try {
    offer = await invoke("update_check");
  } catch {
    // offline, or the releases could not be read: nothing to say
    return;
  }
  if (!offer || installing) return;
  offered = offer;
  $("update").hidden = false;
  $("update").title = `Ibexx ${offer.version} is out: install it and restart`;
  $("update-title").textContent = `Ibexx ${offer.version} is out`;
  $("update-line").textContent = `You have ${offer.current}. Ibexx restarts to finish.`;
  if (localStorage.getItem("update-offered") !== offer.version) {
    localStorage.setItem("update-offered", offer.version);
    showUpdateCard(true);
  }
}
function showUpdateCard(open) {
  $("update-pop").hidden = !open;
  $("update").setAttribute("aria-expanded", String(open));
  if (open) $("update-go").focus();
}
function updateButton(words, meter) {
  $("update-words").textContent = words;
  $("update-meter").hidden = !meter;
  $("update").classList.toggle("busy", installing);
}
// while an agent works the engine will not put the release in: it is asked again until the work
// has ended, and the button says why it waits
async function installUpdate() {
  installing = true;
  updateButton("Updating", true);
  try {
    await invoke("update_install");
  } catch (problem) {
    if (String(problem) === "busy") {
      updateButton("Waiting", false);
      $("update").title = "Ibexx updates when the work under way ends";
      setTimeout(installUpdate, 3000);
      return;
    }
    installing = false;
    updateButton("Update", false);
    // the updater's own words start a sentence of their own: here they go on this one
    const why = plainError(String(problem)).replace(/^[A-Z](?=[a-z])/, (first) => first.toLowerCase());
    $("update-line").textContent = `The update did not go through: ${why}`;
    showUpdateCard(true);
  }
}
listen("ibexx-update-progress", ({ payload }) => {
  if (payload.total) $("update-meter").firstElementChild.style.width = `${Math.min(100, (100 * payload.done) / payload.total)}%`;
});
$("update").onclick = () => {
  if (!installing) showUpdateCard($("update-pop").hidden);
};
$("update-later").onclick = () => showUpdateCard(false);
$("update-go").onclick = () => {
  showUpdateCard(false);
  installUpdate();
};
$("update-notes").onclick = () => offered && invoke("open_link", { url: RELEASES + offered.version }).catch(() => {});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && !$("update-pop").hidden) showUpdateCard(false);
});
document.addEventListener("pointerdown", (event) => {
  if (!$("update-pop").hidden && !event.target.closest(".update-holder")) showUpdateCard(false);
});
setTimeout(lookForUpdate, 4000);
setInterval(lookForUpdate, 6 * 60 * 60 * 1000);

// ------------------------------------------------------------ climbs

// a climb from the app: asked for in the message box, and its tries as they come. the climb itself
// runs in the engine, as `ibexx climb` runs it.
const VERDICTS = { kept: "kept", rejected: "not better", no_change: "no change", no_score: "no score", tampered: "touched a guarded file" };
// a climb from the message box: what is typed there is the goal, and the line under it says how
// it is scored. it runs in a tab of its own when this one holds a conversation.
async function climbFromBox(task) {
  if (starting) return;
  const said = (problem, field) => {
    $("climb-problem").textContent = problem;
    field.focus();
  };
  if (!folder) {
    await chooseFolder();
    if (!folder) return;
  }
  // names as typed, with commas between them
  const named = (field) =>
    $(field)
      .value.split(",")
      .map((path) => path.trim())
      .filter(Boolean);
  const asked = {
    task,
    score: $("climb-score").value.trim(),
    holdout: $("climb-holdout").value.trim() || null,
    hide: named("climb-hide"),
    protect: named("climb-protect"),
    attempts: Number($("climb-tries").value) || 8,
    minutes: Number($("climb-minutes").value) || null,
  };
  // no score command: a reviewer decides. a held-out check has then no score to stand beside
  if (!asked.score && asked.holdout) {
    showClimbExtra(true);
    return said("A held-out check needs a command that prints the score.", $("climb-holdout"));
  }
  // one start for two quick presses, as for a message
  starting = true;
  try {
    // a hidden or read-only file that is not in the folder, or a hidden one on a computer
    // with no sandbox to keep it hidden in, is said on the line, and nothing starts
    if (asked.hide.length || asked.protect.length) {
      try {
        await invoke("climb_guard", { workspace: folder, hide: asked.hide, protect: asked.protect });
      } catch (problem) {
        showClimbExtra(true);
        return said(String(problem), $(String(problem).startsWith("Hidden") ? "climb-hide" : "climb-protect"));
      }
    }
    // the goal goes with the climb, not into the draft of the tab left behind
    $("message").value = "";
    // a climb is a turn of the conversation it is started in: its tries know what the chat
    // found, and what comes of it is told the chat. it went to a tab of its own before
    // a climb is asked for once: the next message is a message again
    setMode("chat");
    await startClimb(asked);
  } finally {
    starting = false;
  }
}

async function startClimb(asked) {
  // a tab that holds a conversation keeps its name
  const fresh = !transcript.querySelector(".turn");
  open(asked.task);
  turn.climb = true;
  if (fresh) nameTab(`Climb: ${asked.task.split("\n")[0].slice(0, 50)}`);
  const meta = [asked.score ? `score: ${asked.score}` : "judged by a reviewer", asked.holdout ? `held out: ${asked.holdout}` : "", asked.hide.length ? `hidden: ${asked.hide.join(", ")}` : "", asked.protect.length ? `read-only: ${asked.protect.join(", ")}` : "", `${asked.attempts} tries`, asked.minutes ? `${asked.minutes} min` : ""]
    .filter(Boolean)
    .join(" · ");
  turn.box.append(el("div", "climb-meta", meta));
  // what the person says while it climbs, then the tries, then the steps of the try running now
  turn.noted = el("ul", "steps said");
  turn.climbList = el("ul", "attempts");
  turn.box.append(turn.noted, turn.climbList, turn.steps);
  setBusy(true, "Climbing");
  try {
    await invoke("start_climb", { tab: TAB, workspace: folder, ...asked, model: $("model").value, effort: effort() || null });
  } catch (error) {
    turn.box.append(el("div", "problem", String(error)));
    setBusy(false);
  }
}

// a line of the climb's record, as it is written
function onClimb(event) {
  if (!turn?.climb) return;
  const row = el("li");
  if (event.type === "trying") {
    // a try has begun: its row is there while it works, and its steps show under the list
    row.classList.add("now");
    row.append(el("span", "n", `try ${event.attempt}`), el("span", "note", "working"), el("span", "verdict", ""), el("span", "score", ""));
  } else if (event.type === "start") {
    row.classList.add("start");
    // with a reviewer deciding there is no score: the record's figure only counts the tries kept
    turn.judged = !!event.judged;
    row.append(el("span", "n", "start"), el("span", "note", "as the folder is now"), el("span", "verdict", ""), el("span", "score", turn.judged ? "" : fmtNum(event.score?.value)));
  } else if (event.type === "attempt") {
    const word = VERDICTS[event.verdict] || String(event.verdict).replaceAll("_", " ");
    const note = el("span", "note", event.note || event.reason || "");
    note.title = note.textContent;
    row.append(el("span", "n", `try ${event.attempt}`), note, el("span", `verdict ${event.verdict}`, word), el("span", "score", event.score && !turn.judged ? fmtNum(event.score.value) : ""));
    // the try is over and its row says what became of it: its steps make way for the next try's
    closeAsk();
    turn.steps.replaceChildren();
    turn.lines.clear();
    turn.tools = 0;
    turn.count.textContent = "";
    turn.reply?.remove();
    turn.reply = null;
    turn.live?.remove();
    turn.live = null;
  } else return;
  // the row of a try that was running gives way to the next row, its own or a newer try's
  turn.trying?.remove();
  turn.trying = event.type === "trying" ? row : null;
  turn.climbList.append(row);
  follow();
  if (camp.part === "dashboard") refreshClimb();
}
// a score as the command line shows it: no digits that are only noise
const fmtNum = (value) => (typeof value === "number" ? String(Number(value.toPrecision(6))) : "");
listen("ibexx-climb", (message) => route(message, onClimb));
// a model failed in a way waiting might mend, and the next one in the settings answers
listen("ibexx-fallback", (message) =>
  route(message, (payload) => {
    if (!turn) return;
    turn.box.append(el("div", "saving off", `${modelName(payload.from)} failed (${payload.why}). ${modelName(payload.to)} answers instead.`));
    follow();
  }),
);

// ------------------------------------------------------------ tabs

// a tab is a session of its own: its folder, its conversation as drawn, its plan, what it cost and
// the question it put. the page shows one; the others keep working, and what the engine sends for
// one of them is drawn into its own pane meanwhile, out of sight.
const tabs = new Map();
let current = null;
let tabsMade = 0;

// the words of the page that belong to the tab on screen, put away when it leaves and written back
// when it comes again
const OWN_TEXT = ["context", "tokens-in", "tokens-out", "session", "restore-note", "state"];
const GATE_ROWS = ["write", "network", "shell"];

function makeTab(id, folderOf, pane = el("div", "tab-pane")) {
  const tab = {
    id,
    folder: folderOf || "",
    busy: false,
    turn: null,
    asked: null,
    chosen: null,
    queued: new Map(),
    plan: { goal: "", steps: [], behind: 0, finished: false, from: new Map(), clocks: [] },
    all: { ms: 0, input: 0, output: 0, read: 0, dollars: 0, priced: true, files: new Set(), saves: [] },
    camp: { part: camp.part, cards: [], approved: new Set(), rejected: new Set(), rejecting: null, corrected: new Map(), correcting: null, said: [], helpers: new Map(), lit: new Set(), at: "" },
    pinned: true,
    replaying: false,
    armed: null,
    pasted: [],
    starting: false,
    pane,
    draft: "",
    scroll: 0,
    title: "New session",
    gate: { write: true, network: false, shell: false },
    text: { context: "0%", "tokens-in": "0", "tokens-out": "0", session: "No save point yet", "restore-note": "", state: "Ready" },
    bar: "0",
    closing: false,
  };
  tabs.set(id, tab);
  return tab;
}

// the page's working state is the tab's: put away into it, and taken out of it
function keep(tab) {
  Object.assign(tab, { folder, busy, turn, asked, chosen, queued, plan, all, camp, pinned, replaying, armed, pasted, starting });
  for (const id of OWN_TEXT) tab.text[id] = $(id).textContent;
  tab.bar = $("context-bar").style.width;
  for (const row of GATE_ROWS) tab.gate[row] = document.querySelector(`.gate-switch[data-row="${row}"]`)?.getAttribute("aria-pressed") === "true";
}
function take(tab) {
  // which part of basecamp is open is the person's choice, not the tab's
  const part = camp.part;
  ({ folder, busy, turn, asked, chosen, queued, plan, all, camp, pinned, replaying, armed, pasted, starting } = tab);
  camp.part = part;
  transcript = tab.pane;
  TAB = tab.id;
  for (const id of OWN_TEXT) $(id).textContent = tab.text[id];
  $("context-bar").style.width = tab.bar;
  for (const row of GATE_ROWS) showGate(row, tab.gate[row]);
}

// what the engine sent for a tab off screen: handled as for the one on screen, in its state and
// its pane, and the page is the shown tab's again before anything is drawn
// more than nothing while news of a tab that is not on screen is handled as if it were
let offScreen = 0;
function withTab(tab, handle) {
  const shown = current;
  keep(shown);
  current = tab;
  take(tab);
  offScreen += 1;
  try {
    handle();
  } finally {
    offScreen -= 1;
    keep(tab);
    current = shown;
    take(shown);
    showPanel();
    showCards();
    showAgents();
    // the tab on screen may be in the folder the other one just worked in
    if (camp.part === "map" && movedGround.has(folder)) loadMap();
  }
}

// news of a tab: to the tab it names. a message without a tab is the first tab's
function route(message, handle) {
  const tab = tabs.get(message.payload?.tab ?? 0);
  if (!tab) return;
  if (tab === current) handle(message.payload);
  else withTab(tab, () => handle(message.payload));
  showTabs();
}

function nameTab(title) {
  if (current) current.title = title;
  showTabs();
}

// the strip: each tab with what it is doing, its folder, and a way to close it
function showTabs() {
  const list = $("tab-list");
  if (!list || !current) return;
  list.replaceChildren();
  for (const tab of tabs.values()) {
    const shown = tab === current;
    const working = shown ? busy : tab.busy;
    const asking = (shown ? asked : tab.asked) !== null;
    const any = tab.pane.querySelector(".turn") !== null;
    const where = shown ? folder : tab.folder;
    const kind = working && asking ? "asking" : working ? "working" : any ? "done" : "";
    const item = el("div", `tab ${kind}${shown ? " on" : ""}`);
    item.setAttribute("role", "tab");
    item.setAttribute("aria-selected", String(shown));
    item.dataset.tab = String(tab.id);
    item.title = [tab.title, where, asking ? "Waiting for your answer" : working ? "Working" : ""].filter(Boolean).join("\n");
    item.append(icon(kind === "asking" ? "i-dot" : working ? "i-working" : any ? "i-check" : "i-dot"), el("span", "title", tab.title));
    if (where) item.append(el("small", "tab-folder", fileName(where)));
    const close = el("button", "tab-close");
    close.append(icon("i-cross", "small"));
    close.title = tab.closing ? "Press again to stop the work and close" : "Close tab (Ctrl+W)";
    close.setAttribute("aria-label", close.title);
    if (tab.closing) item.classList.add("closing");
    close.onclick = (event) => {
      event.stopPropagation();
      closeTab(tab.id);
    };
    item.append(close);
    item.onclick = () => switchTo(tab.id);
    list.append(item);
  }
}

function switchTo(id) {
  const tab = tabs.get(id);
  if (!tab || tab === current) return;
  closeDiff();
  closeMenu();
  hideUnread();
  current.draft = $("message").value;
  current.scroll = scroller.scrollTop;
  keep(current);
  current.pane.classList.remove("on");
  current = tab;
  take(tab);
  tab.pane.classList.add("on");
  $("message").value = tab.draft;
  showPasted();
  showFolder();
  showPanel();
  showCards();
  showAgents();
  if (camp.part === "map") loadMap();
  setBusy(busy, tab.text.state);
  scroller.scrollTop = tab.scroll;
  showTabs();
  $("message").focus();
}

// a new tab, in the folder of the one on screen, with a new conversation
function newTab() {
  const tab = makeTab(++tabsMade, folder);
  scroller.append(tab.pane);
  switchTo(tab.id);
  resetConversation();
  return tab;
}

// a tab at work closes on a second press, which stops the work. the last tab is not left empty:
// a new one takes its place.
async function closeTab(id) {
  const tab = tabs.get(id);
  if (!tab) return;
  const working = tab === current ? busy : tab.busy;
  if (working && !tab.closing) {
    tab.closing = true;
    showTabs();
    setTimeout(() => {
      tab.closing = false;
      showTabs();
    }, 3000);
    return;
  }
  tab.closing = false;
  invoke("close_tab", { tab: id }).catch(() => {});
  // the new tab has a number of its own. started over under the old one, the closed tab's work,
  // which goes on to the end of its step, was let into the folder beside the next message and
  // wrote what it still had to say into the new conversation
  if (tabs.size === 1) {
    newTab();
    showSessions();
  }
  const ids = [...tabs.keys()];
  const at = ids.indexOf(id);
  if (tab === current) switchTo(ids[at + 1] ?? ids[at - 1]);
  tab.pane.remove();
  tabs.delete(id);
  showTabs();
}

$("fresh").onclick = () => newTab();
// Ctrl+T a new tab, Ctrl+W closes the one on screen, Ctrl+Tab and Ctrl+Shift+Tab go to the next and the one before
document.addEventListener("keydown", (event) => {
  // not under the large map, which is of the tab on screen
  if (!event.ctrlKey || event.altKey || event.metaKey || atHome() || setup || !$("map-large").hidden) return;
  const ids = [...tabs.keys()];
  const at = ids.indexOf(current.id);
  if (event.key.toLowerCase() === "t" && !event.shiftKey) newTab();
  else if (event.key.toLowerCase() === "w" && !event.shiftKey) closeTab(current.id);
  else if (event.key === "Tab") switchTo(ids[(at + (event.shiftKey ? ids.length - 1 : 1)) % ids.length]);
  else return;
  event.preventDefault();
});

// the first tab: the page as it was made
current = makeTab(0, folder, transcript);
transcript.classList.add("on");
keep(current);
showTabs();

// the side panel is out unless it was put away
if (localStorage.getItem("panel") === "hidden") $("panel-toggle").click();
showFolder();
showPanel();
// the folder in use is on the list of folders worked in, whichever way it was first chosen
if (folder) rememberFolder(folder);
if (folder && transcript.querySelector("#empty")) fillEmpty(transcript.querySelector("#empty"));
showHome();

// started from a script with a folder and a task: begin at once, past the home screen
invoke("opening").then(async (opening) => {
  if (!opening) {
    await loadConnections();
    return fillHome();
  }
  const [startFolder, task, model, withBrowser] = opening;
  leaveHome();
  folder = startFolder;
  rememberFolder(folder);
  showFolder();
  if (model) $("model").value = model;
  showModel();
  $("message").value = task;
  (withBrowser === null ? Promise.resolve() : setBrowser(withBrowser)).then(send);
});
