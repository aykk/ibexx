//! The `lookup` tool: a name in a file, asked of the project's language
//! server. Where it is defined, every place that uses it, or its type and
//! documentation. A text search finds a spelling; a server knows which of
//! several things with one name is meant, through imports, types and
//! methods. Off unless asked for, until a test shows what it is worth.

use crate::lsp::{Ask, Found, Gate, Looked, Place};
use crate::tools::{resolve_read, Registry, Tool, ToolCtx};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::fs;
use std::sync::Arc;

/// The most places of an answer shown line by line.
const PLACES_SHOWN: usize = 40;
/// The most of a hover's text given back.
const HOVER_SHOWN: usize = 2_000;

pub struct Lookup;

pub fn register(tools: &mut Registry) {
    tools.register(Arc::new(Lookup));
}

/// Where `name` stands on `line`, counted as a language server counts: in
/// UTF-16 units from the line's start. As a word of its own first, so that
/// `id` is not found inside `width`; anywhere on the line failing that.
fn column_of(line: &str, name: &str) -> Option<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let alone = line.match_indices(name).find(|(at, _)| {
        let before = line[..*at].chars().next_back();
        let after = line[at + name.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    });
    let at = alone.or_else(|| line.match_indices(name).next())?.0;
    Some(line[..at].encode_utf16().count())
}

/// A place as a line of an answer: the path from the project's top, the
/// line, and what the line holds. A place outside the project, in a
/// library, is named and not read.
fn shown(ctx: &ToolCtx, place: &Place) -> Option<String> {
    let inside = crate::tools::resolved(&place.path);
    let top = crate::tools::resolved(&ctx.workspace);
    let Ok(below) = inside.strip_prefix(&top) else {
        return Some(format!(
            "{}:{} (outside the project)",
            place.path.display(),
            place.line
        ));
    };
    let key = below.to_string_lossy().replace('\\', "/");
    // a file the agent may not read is not named either
    let path = resolve_read(ctx, &key).ok()?;
    let text = fs::read_to_string(path).unwrap_or_default();
    let held = text.lines().nth(place.line.saturating_sub(1)).unwrap_or("");
    Some(format!("{key}:{}: {}", place.line, held.trim()))
}

fn file_of(line: &str) -> &str {
    line.split(':').next().unwrap_or(line)
}

impl Tool for Lookup {
    fn name(&self) -> &str {
        "lookup"
    }
    fn description(&self) -> &str {
        "Ask this project's language server about a name in a file. `what` is `definition` (where the name is defined), `references` (every place that uses it) or `hover` (its type or signature, and its documentation). It knows what a text search cannot: which of several things with one name is meant, through imports, types and methods. Give the file, the line the name stands on, and the name as it is written there. A server needs a moment after it starts: an empty answer early on is worth one more try."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "what": {"type": "string", "enum": ["definition", "references", "hover"]},
                "path": {"type": "string", "description": "The file the name stands in."},
                "line": {"type": "integer", "minimum": 1, "description": "The line the name stands on, counted from 1."},
                "name": {"type": "string", "description": "The name, as it is written on that line."}
            },
            "required": ["what", "path", "line", "name"]
        })
    }
    fn effect(&self, _args: &Value) -> crate::effects::Effect {
        crate::effects::Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        // a server reads every file of the project, and what it answers
        // could hold a line of one the agent may not read
        if ctx.rules.has_hidden() {
            bail!("the language server is not asked while paths are hidden from the agent");
        }
        let ask = match args.get("what").and_then(Value::as_str) {
            Some("definition") => Ask::Definition,
            Some("references") => Ask::References,
            Some("hover") => Ask::Hover,
            _ => bail!("`what` is one of definition, references and hover"),
        };
        let given = args.get("path").and_then(Value::as_str).unwrap_or("");
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let line = args.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
        if given.is_empty() || name.is_empty() || line == 0 {
            bail!("`path`, `line` (from 1) and `name` are all needed");
        }
        let path = resolve_read(ctx, given)?;
        let text = fs::read_to_string(&path)
            .map_err(|error| anyhow::anyhow!("`{given}` could not be read: {error}"))?;
        let Some(held) = text.lines().nth(line - 1) else {
            bail!(
                "`{given}` has {} lines, and no line {line}",
                text.lines().count()
            );
        };
        let Some(column) = column_of(held, name) else {
            bail!(
                "line {line} of `{given}` does not hold `{name}`. It reads: {}",
                held.trim()
            );
        };
        let servers = ctx.diagnostics.clone().unwrap_or_else(crate::lsp::shared);
        let looked = servers.look_up(
            &ctx.workspace,
            &path,
            line - 1,
            column,
            ask,
            Gate {
                permit: ctx.permit.as_ref(),
                stop: ctx.stop.as_deref(),
            },
        )?;
        let Looked { found, whole } = looked;
        let mut out = said(ctx, ask, name, found);
        if !whole {
            out.push_str("\n[The language server was still reading the project as it answered: places in files it had not reached are missing. Ask again in a little while, or check with `search`.]");
        }
        Ok(out)
    }
}

/// A server's answer in the words of the tool.
fn said(ctx: &ToolCtx, ask: Ask, name: &str, found: Found) -> String {
    let nothing = || {
        format!(
            "The language server named nothing for `{name}` there. It may still be reading the project: try once more in a little while, or find the name with `search`."
        )
    };
    match found {
        Found::Text(text) => {
            let text = text.trim();
            if text.is_empty() {
                return nothing();
            }
            let mut cut = text.len().min(HOVER_SHOWN);
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            match cut < text.len() {
                true => format!("{}\n[cut short here]", &text[..cut]),
                false => text.to_string(),
            }
        }
        Found::Places(places) => {
            let lines: Vec<String> = places
                .iter()
                .filter_map(|place| shown(ctx, place))
                .collect();
            if lines.is_empty() {
                return nothing();
            }
            let mut files: Vec<&str> = lines.iter().map(|line| file_of(line)).collect();
            files.dedup();
            let mut out = match ask {
                Ask::References => format!(
                    "`{name}` is used in {} place{} in {} file{}:\n",
                    lines.len(),
                    if lines.len() == 1 { "" } else { "s" },
                    files.len(),
                    if files.len() == 1 { "" } else { "s" },
                ),
                _ => format!("`{name}` is defined at:\n"),
            };
            for line in lines.iter().take(PLACES_SHOWN) {
                let _ = writeln!(out, "{line}");
            }
            if lines.len() > PLACES_SHOWN {
                // the rest by file, so that none goes unnamed
                let mut rest: Vec<(&str, usize)> = Vec::new();
                for line in &lines[PLACES_SHOWN..] {
                    match rest.last_mut() {
                        Some((file, count)) if *file == file_of(line) => *count += 1,
                        _ => rest.push((file_of(line), 1)),
                    }
                }
                let named: Vec<String> = rest
                    .iter()
                    .map(|(file, count)| format!("{file} ({count})"))
                    .collect();
                let _ = writeln!(
                    out,
                    "[and {} more, in: {}]",
                    lines.len() - PLACES_SHOWN,
                    named.join(", ")
                );
            }
            out.trim_end().to_string()
        }
    }
}
