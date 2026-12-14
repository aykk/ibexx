//! `topo_query`: several looking steps in one call. Each step narrows or
//! moves a set of files and hands it to the next; `outline` and `read` show
//! what is in them.

use super::{Lang, Map};
use crate::effects::Effect;
use crate::tools::{grep, resolve_read, Tool, ToolCtx};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub struct Query;

/// The most steps one call takes.
const MAX_STEPS: usize = 12;
/// Files an `outline` shows.
const OUTLINED: usize = 20;
/// Definitions an `outline` shows for each file.
const OUTLINE_DEFS: usize = 40;
/// Files a `read` shows.
const READ_FILES: usize = 5;
/// Lines a `read` shows of each file.
const READ_LINES: usize = 300;
/// Files listed at the end, when no step showed them.
const LISTED: usize = 50;

impl Tool for Query {
    fn name(&self) -> &str {
        "topo_query"
    }
    fn description(&self) -> &str {
        "Several looking steps in one call, in place of a search, then a filter, then reading. Each step works on a set of files and hands it on. Steps, in `steps`: {\"op\":\"search\",\"pattern\":REGEX} the files whose text matches; {\"op\":\"find\",\"name\":TEXT} the files that define a name, or whose path or definitions contain the text; {\"op\":\"filter\",\"ext\":\"py\",\"path\":TEXT} keep files with that extension and that text in their path; {\"op\":\"deps\",\"direction\":\"uses\"|\"used_by\"} move to the files these use, or that use these; {\"op\":\"limit\",\"n\":N} keep the first N; {\"op\":\"outline\"} show each file's definitions with their lines; {\"op\":\"read\",\"start\":L,\"end\":L} show the files' text. A search or find after the first step keeps only files already in the set."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "op": {"type": "string", "enum": ["search", "find", "filter", "deps", "limit", "outline", "read"]},
                            "pattern": {"type": "string"},
                            "name": {"type": "string"},
                            "ext": {"type": "string"},
                            "path": {"type": "string"},
                            "direction": {"type": "string", "enum": ["uses", "used_by"]},
                            "n": {"type": "integer", "minimum": 1},
                            "start": {"type": "integer", "minimum": 1},
                            "end": {"type": "integer", "minimum": 1}
                        },
                        "required": ["op"]
                    }
                }
            },
            "required": ["steps"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let Some(steps) = args.get("steps").and_then(Value::as_array) else {
            bail!("give `steps`, a list such as [{{\"op\":\"search\",\"pattern\":\"login\"}},{{\"op\":\"outline\"}}]");
        };
        if steps.is_empty() || steps.len() > MAX_STEPS {
            bail!("give 1 to {MAX_STEPS} steps");
        }
        let map = Map::build(ctx)?;
        // none yet: the first step that needs a set starts from every mapped file
        let mut set: Option<Vec<String>> = None;
        let mut trail: Vec<String> = Vec::new();
        let mut blocks: Vec<String> = Vec::new();
        let mut showed = false;
        for (at, step) in steps.iter().enumerate() {
            let text = |key: &str| {
                step.get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            };
            let op = text("op").unwrap_or("");
            let every = || map.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
            let keep_known = |found: Vec<String>, set: &Option<Vec<String>>| match set {
                None => found,
                Some(had) => found.into_iter().filter(|p| had.contains(p)).collect(),
            };
            let label;
            match op {
                "search" => {
                    let Some(pattern) = text("pattern") else {
                        bail!("step {}: `search` needs `pattern`", at + 1);
                    };
                    let mut found: Vec<String> = grep(ctx, &ctx.workspace, pattern, 1, false, None)?
                        .into_iter()
                        .map(|(path, _, _)| path)
                        .collect();
                    found.sort();
                    found.dedup();
                    set = Some(keep_known(found, &set));
                    label = format!("search `{pattern}`");
                }
                "find" => {
                    let Some(name) = text("name") else {
                        bail!("step {}: `find` needs `name`", at + 1);
                    };
                    set = Some(keep_known(map.files_for(name), &set));
                    label = format!("find `{name}`");
                }
                "filter" => {
                    let ext = text("ext").map(|e| e.trim_start_matches('.').to_lowercase());
                    let part = text("path").map(str::to_lowercase);
                    let had = set.take().unwrap_or_else(every);
                    set = Some(
                        had.into_iter()
                            .filter(|p| {
                                let lower = p.to_lowercase();
                                ext.as_ref().is_none_or(|e| {
                                    Path::new(&lower).extension().is_some_and(|x| x == e.as_str())
                                }) && part.as_ref().is_none_or(|s| lower.contains(s.as_str()))
                            })
                            .collect(),
                    );
                    label = "filter".to_string();
                }
                "deps" => {
                    let direction = text("direction").unwrap_or("uses");
                    if !matches!(direction, "uses" | "used_by") {
                        bail!("step {}: `direction` takes uses or used_by", at + 1);
                    }
                    let had = set.take().unwrap_or_else(every);
                    set = Some(map.neighbours(&had, direction == "uses"));
                    label = format!("deps {direction}");
                }
                "limit" => {
                    let n = step.get("n").and_then(Value::as_u64).unwrap_or(10) as usize;
                    let mut had = set.take().unwrap_or_else(every);
                    had.truncate(n.max(1));
                    set = Some(had);
                    label = format!("limit {n}");
                }
                "outline" => {
                    let had = set.clone().unwrap_or_else(every);
                    blocks.push(map.outline(&had));
                    showed = true;
                    label = "outline".to_string();
                }
                "read" => {
                    let had = set.clone().unwrap_or_default();
                    let start = step.get("start").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
                    let end = step.get("end").and_then(Value::as_u64).map(|e| e as usize);
                    blocks.push(read(ctx, &had, start, end));
                    showed = true;
                    label = "read".to_string();
                }
                other => bail!(
                    "step {}: `op` takes search, find, filter, deps, limit, outline or read, got `{other}`",
                    at + 1
                ),
            }
            let count = set.as_ref().map_or(map.files.len(), Vec::len);
            trail.push(format!("{label}: {count} files"));
        }
        let mut out = format!("{}\n", trail.join(" -> "));
        for block in blocks {
            out.push('\n');
            out.push_str(&block);
        }
        if !showed {
            let had = set.unwrap_or_default();
            out.push('\n');
            if had.is_empty() {
                out.push_str("No files.\n");
            }
            for path in had.iter().take(LISTED) {
                out.push_str(&format!("{path}\n"));
            }
            if had.len() > LISTED {
                out.push_str(&format!("and {} more\n", had.len() - LISTED));
            }
        }
        Ok(out)
    }
}

impl Map {
    /// The files that define `name`; or, failing that, those whose
    /// definitions or path contain it.
    fn files_for(&self, name: &str) -> Vec<String> {
        if let Some(files) = self.definers.get(name) {
            return self
                .by_rank(files)
                .into_iter()
                .map(|i| self.files[i].path.clone())
                .collect();
        }
        let lower = name.to_lowercase();
        let found: Vec<usize> = (0..self.files.len())
            .filter(|&i| {
                let file = &self.files[i];
                file.path.to_lowercase().contains(&lower)
                    || file
                        .defs
                        .iter()
                        .any(|d| d.name.to_lowercase().contains(&lower))
            })
            .collect();
        self.by_rank(&found)
            .into_iter()
            .map(|i| self.files[i].path.clone())
            .collect()
    }

    /// The files those in `set` use, or that use them.
    fn neighbours(&self, set: &[String], uses: bool) -> Vec<String> {
        let mut found: BTreeSet<usize> = BTreeSet::new();
        for path in set {
            let Some(i) = self.index_of(path) else {
                continue;
            };
            if uses {
                found.extend(self.uses[i].keys());
            } else {
                found.extend(&self.used_by[i]);
            }
        }
        self.by_rank(&found.into_iter().collect::<Vec<_>>())
            .into_iter()
            .map(|i| self.files[i].path.clone())
            .collect()
    }

    fn outline(&self, set: &[String]) -> String {
        if set.is_empty() {
            return "outline: no files.\n".to_string();
        }
        let mut out = String::new();
        for path in set.iter().take(OUTLINED) {
            let Some(i) = self.index_of(path) else {
                let why = match Lang::of(Path::new(path)) {
                    None => "not a language the map reads",
                    Some(_) => "not in the map",
                };
                out.push_str(&format!("{path}: no outline, {why}\n"));
                continue;
            };
            let file = &self.files[i];
            out.push_str(&format!("{}\n", self.header(i)));
            if file.defs.is_empty() {
                out.push_str("  defines nothing the map reads\n");
            }
            for def in file.defs.iter().take(OUTLINE_DEFS) {
                out.push_str(&format!("  {}-{}: {}\n", def.line, def.end, def.text));
            }
            if file.defs.len() > OUTLINE_DEFS {
                out.push_str(&format!("  and {} more\n", file.defs.len() - OUTLINE_DEFS));
            }
        }
        if set.len() > OUTLINED {
            out.push_str(&format!("and {} more files\n", set.len() - OUTLINED));
        }
        out
    }
}

/// The text of the first files of the set, from `start` to `end`.
fn read(ctx: &ToolCtx, set: &[String], start: usize, end: Option<usize>) -> String {
    if set.is_empty() {
        return "read: no files.\n".to_string();
    }
    let mut out = String::new();
    for path in set.iter().take(READ_FILES) {
        // the same refusal as `read_file`: a hidden path is never read
        let text = resolve_read(ctx, path)
            .ok()
            .and_then(|at| fs::read(at).ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        let Some(text) = text else {
            out.push_str(&format!("== {path}: cannot be read\n"));
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        let last = end.unwrap_or(lines.len()).min(lines.len());
        let shown_last = last.min(start.saturating_add(READ_LINES - 1));
        out.push_str(&format!(
            "== {path} (lines {start}-{shown_last} of {})\n",
            lines.len()
        ));
        for (n, line) in lines.iter().enumerate().take(shown_last).skip(start - 1) {
            out.push_str(&format!("{:>5}  {line}\n", n + 1));
        }
        if last > shown_last {
            out.push_str(&format!(
                "[{} more lines; read with a later `start`]\n",
                last - shown_last
            ));
        }
    }
    if set.len() > READ_FILES {
        out.push_str(&format!(
            "[{} more files not read; narrow the set first]\n",
            set.len() - READ_FILES
        ));
    }
    out
}
