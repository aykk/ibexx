// the window only shows what the engine records. every event of its log arrives here as it is written.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const pick = window.__TAURI__.dialog.open;

const $ = (id) => document.getElementById(id);
const transcript = $("transcript");

// list prices per million tokens: prompt, output, the share a cache read costs, and for one model the
// prompt size above which everything costs five times as much. shown as "about", never as a bill.
const PRICES = {
  "claude-haiku-5-5": { prompt: 0.1, output: 0.5, read: 0.1, long: 100000 },
  "claude-sonnet-5-5": { prompt: 2, output: 10, read: 0.05 },
  "claude-opus-5-5": { prompt: 4, output: 20, read: 0.05 },
  "claude-fable-5-2": { prompt: 8, output: 40, read: 0.025 },
};
const WRITE_FOR_AN_HOUR = 2; // what writing to the one-hour cache costs, times the prompt price

const VERBS = { read_file: "Read", list_dir: "Listed", search: "Searched", write_file: "Wrote", edit_file: "Edited", shell: "Shell" };

let folder = localStorage.getItem("folder") || "";
let busy = false;
let turn = null; // the Ibexx block now being filled
let asked = null; // the question now on screen
const totals = { input: 0, output: 0 };

function short(n) {
  if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
  if (n >= 1e3) return Math.round(n / 1e3) + "k";
  return String(n);
}

function clock() {
  return new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

// plain text, with `code` set apart. nothing from a model is ever put in as markup.
function prose(node, text) {
  text.split(/(`[^`\n]+`)/).forEach((part) => {
    if (part.length > 2 && part.startsWith("`") && part.endsWith("`")) node.append(el("code", "", part.slice(1, -1)));
    else node.append(document.createTextNode(part));
  });
}

function block(speaker) {
  $("empty")?.remove();
  const box = el("div", "turn");
  const who = el("div", "who");
  who.append(el("span", "speaker", speaker), el("span", "time", clock()));
  box.append(who);
  transcript.append(box);
  return box;
}

function follow() {
  transcript.scrollTop = transcript.scrollHeight;
}

function showFolder() {
  $("folder-name").textContent = folder ? folder.split(/[\\/]/).filter(Boolean).pop() : "Choose a folder";
  $("folder").title = folder || "Choose the project folder";
}

function setBusy(now, state) {
  busy = now;
  $("go").textContent = now ? "Stop" : "Send";
  $("go").classList.toggle("stop", now);
  $("state").textContent = state || (now ? "Working" : "Ready");
}

function cost(model, usage) {
  const price = PRICES[model];
  if (!price) return null;
  const read = usage.cache_read_tokens || 0;
  const written = usage.cache_write_tokens || 0;
  const rest = usage.input_tokens - read - written;
  const times = price.long && usage.input_tokens > price.long ? 5 : 1;
  return (times * (rest * price.prompt + read * price.prompt * price.read + written * price.prompt * WRITE_FOR_AN_HOUR + usage.output_tokens * price.output)) / 1e6;
}

function tally() {
  const t = turn;
  const seconds = Math.round((Date.now() - t.started) / 1000);
  const line = el("div", "tally");
  const figure = (value, word) => {
    const part = el("span");
    part.append(el("b", "", value), document.createTextNode(" " + word));
    return part;
  };
  line.append(figure(seconds >= 60 ? `${Math.floor(seconds / 60)}m ${seconds % 60}s` : `${seconds}s`, ""));
  line.append(figure(short(t.input + t.output), "tokens"));
  if (t.input) line.append(figure(Math.round((100 * t.read) / t.input) + "%", "from cache"));
  if (t.dollars !== null) line.append(figure("$" + t.dollars.toFixed(t.dollars < 0.01 ? 4 : 2), "at list price"));
  t.box.append(line);
}

async function send() {
  if (busy) {
    setBusy(true, "Stopping after this step");
    await invoke("stop");
    return;
  }
  const text = $("message").value.trim();
  if (!text) return;
  if (!folder) {
    await chooseFolder();
    if (!folder) return;
  }
  if (!(await invoke("has_key"))) {
    $("key").hidden = false;
    $("key-input").focus();
    return;
  }
  const you = block("You");
  you.append(el("div", "said", text));
  $("message").value = "";
  const box = block("Ibexx");
  const steps = el("ul", "steps");
  box.append(steps);
  turn = { box, steps, lines: new Map(), started: Date.now(), input: 0, output: 0, read: 0, dollars: PRICES[$("model").value] ? 0 : null, model: $("model").value };
  setBusy(true);
  follow();
  try {
    await invoke("send", { workspace: folder, text, model: turn.model });
  } catch (problem) {
    box.append(el("div", "problem", String(problem)));
    setBusy(false);
  }
}

async function chooseFolder() {
  const chosen = await pick({ directory: true, multiple: false, title: "Project folder" });
  if (typeof chosen === "string" && chosen) {
    if (chosen !== folder) $("session").textContent = "";
    folder = chosen;
    localStorage.setItem("folder", folder);
    showFolder();
  }
}

function onEvent(event) {
  if (!turn) return;
  if (event.type === "model_response") {
    const usage = event.usage;
    turn.input += usage.input_tokens;
    turn.output += usage.output_tokens;
    turn.read += usage.cache_read_tokens || 0;
    if (turn.dollars !== null) turn.dollars += cost(turn.model, usage);
    totals.input += usage.input_tokens;
    totals.output += usage.output_tokens;
    $("context").textContent = short(usage.input_tokens);
    $("tokens-in").textContent = short(totals.input);
    $("tokens-out").textContent = short(totals.output);
    if (event.text && event.tool_calls.length) {
      // a remark made on the way, before more steps
      const note = el("li", "note");
      prose(note, event.text);
      turn.steps.append(note);
    }
    for (const call of event.tool_calls) {
      // the colour the step will most likely get, so a command is red while it still waits for a yes.
      // the engine's own verdict replaces it when it comes.
      const guess = call.name === "shell" ? "irreversible" : call.name === "write_file" || call.name === "edit_file" ? "write" : "";
      const line = el("li", "step " + guess);
      const args = call.args || {};
      const target = el("span", "target", String(args.command ?? args.path ?? args.pattern ?? ""));
      target.title = target.textContent;
      line.append(el("span", "dot"), el("span", "verb", VERBS[call.name] || call.name), target, el("span", "took", ""));
      turn.steps.append(line);
      turn.lines.set(call.id, line);
    }
    if (event.text && !event.tool_calls.length) {
      turn.reply?.remove();
      turn.reply = el("div", "reply");
      prose(turn.reply, event.text);
      turn.box.append(turn.reply);
    }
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
    const line = turn.lines.get(event.call_id);
    if (line && !line.classList.contains("declined")) {
      // a step too quick to time gets no figure rather than "0 ms"
      const took = event.ms >= 1000 ? (event.ms / 1000).toFixed(1) + " s" : event.ms > 0 ? event.ms + " ms" : "";
      line.querySelector(".took").textContent = event.ok ? took : "Failed";
      if (!event.ok) line.classList.add("failed");
    }
  } else if (event.type === "snapshot" && event.label === "start") {
    $("session").textContent = "save point " + event.id.slice(0, 7);
  }
  follow();
}

function closeAsk() {
  asked?.box.remove();
  asked = null;
}

function onAsk(ask) {
  if (!turn) return;
  closeAsk();
  const kind = ask.effect === "network" ? "network use" : "commands";
  const box = el("div", "ask");
  const choice = (label, key, allow, always) => {
    const button = el("button");
    button.append(el("span", "", label), el("kbd", "", key));
    button.onclick = () => invoke("answer", { allow, always, effect: ask.effect });
    box.append(button);
    return button;
  };
  const first = choice("Allow", "enter", true, false);
  choice(`Allow ${kind} for this conversation`, "", true, true);
  choice("Deny", "esc", false, false);
  turn.steps.append(box);
  asked = { box, effect: ask.effect };
  $("state").textContent = "Waiting for you";
  follow();
  first.focus();
}

function onFinished(finished) {
  if (!turn) return;
  closeAsk();
  if (finished.error) turn.box.append(el("div", "problem", finished.error));
  else if (finished.stop !== "done") turn.box.append(el("div", "note", finished.stop === "stopped" ? "Stopped." : `Stopped: ${finished.stop}.`));
  tally();
  setBusy(false);
  if (finished.error && /API key/.test(finished.error)) $("key").hidden = false;
  turn = null;
  follow();
  $("message").focus();
}

listen("ibexx-event", (message) => onEvent(message.payload));
listen("ibexx-ask", (message) => onAsk(message.payload));
listen("ibexx-finished", (message) => onFinished(message.payload));

$("go").onclick = send;
$("folder").onclick = chooseFolder;
$("fresh").onclick = async () => {
  if (busy) return;
  await invoke("new_conversation");
  transcript.replaceChildren();
  totals.input = totals.output = 0;
  for (const id of ["context", "tokens-in", "tokens-out"]) $(id).textContent = "0";
  $("session").textContent = "";
};
$("message").addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    send();
  }
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && asked) invoke("answer", { allow: false, always: false, effect: asked.effect });
});
$("key-save").onclick = async () => {
  const key = $("key-input").value.trim();
  if (!key) return;
  await invoke("save_key", { key });
  $("key-input").value = "";
  $("key").hidden = true;
  $("message").focus();
};
$("model").value = localStorage.getItem("model") || $("model").value;
$("model").onchange = () => localStorage.setItem("model", $("model").value);

showFolder();
$("message").focus();

// started from a script with a folder and a task: begin at once
invoke("opening").then((opening) => {
  if (!opening) return;
  const [startFolder, task, model] = opening;
  folder = startFolder;
  showFolder();
  if (model) $("model").value = model;
  $("message").value = task;
  send();
});
