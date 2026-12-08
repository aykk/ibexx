//! `topo_analyze`: questions about the whole code, answered from the map
//! without opening a file.

use super::{folder, reach_of, Def, Map, Reach, FILES_SHOWN, NAMES_SHOWN};
use crate::effects::Effect;
use crate::tools::{Tool, ToolCtx};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub struct Analyze;

const ACTIONS: [&str; 7] = [
    "unused",
    "packages",
    "symbols",
    "call_graph",
    "members",
    "search",
    "duplicates",
];

/// Entries a list shows when no limit is given.
const LIST_SHOWN: usize = 30;

impl Tool for Analyze {
    fn name(&self) -> &str {
        "topo_analyze"
    }
    fn description(&self) -> &str {
        "Questions about the whole code, answered from the code map without opening a file. `unused`: definitions other files could use and nothing uses (check before deleting: a library's users, a framework calling by name, or a script may still use one). `packages`: the folders, and which use which. `symbols` with `kind` (class, function, method, interface, type, constant, module, macro): every definition of that kind, most used first. `call_graph` with `name`: who calls it and what it calls. `members` with `name`: what is defined inside a class or other block. `search` with `name`: definitions whose name contains it. `duplicates`: names defined in more than one file of a language."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ACTIONS},
                "name": {"type": "string", "description": "For call_graph, members and search."},
                "kind": {"type": "string", "description": "For symbols."},
                "limit": {"type": "integer", "minimum": 1, "description": "How many entries a list shows. Defaults to 30."}
            },
            "required": ["action"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        if !ACTIONS.contains(&action) {
            bail!("`action` takes {}, got `{action}`", ACTIONS.join(", "));
        }
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(LIST_SHOWN, |n| n.clamp(1, 500) as usize);
        let needs = |key: &str| -> Result<&str> {
            text(key).ok_or_else(|| anyhow::anyhow!("`{action}` needs `{key}`"))
        };
        let map = Map::build(ctx)?;
        Ok(match action {
            "unused" => map.unused(limit),
            "packages" => map.packages(limit),
            "symbols" => map.symbols(text("kind"), limit),
            "call_graph" => map.call_graph(needs("name")?),
            "members" => map.members(needs("name")?),
            "search" => map.search(needs("name")?, limit),
            _ => map.duplicates(limit),
        })
    }
}

/// A file whose definitions are run by a test runner, not called.
fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    path.split('/')
        .any(|part| matches!(part, "test" | "tests" | "__tests__" | "spec" | "testing"))
        || name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("tests.py")
}

/// A name a runtime or a tool calls by itself.
fn called_by_name(name: &str) -> bool {
    name == "main"
        || name.starts_with("test")
        || name.starts_with("Test")
        || (name.starts_with("__") && name.ends_with("__"))
}

impl Map {
    fn line_of(&self, i: usize, def: &Def) -> String {
        format!("{}:{}: {}", self.files[i].path, def.line, def.text)
    }

    fn unused(&self, limit: usize) -> String {
        let mut found: Vec<(usize, &Def)> = Vec::new();
        for (i, file) in self.files.iter().enumerate() {
            if is_test_file(&file.path) {
                continue;
            }
            for def in &file.defs {
                // `button.onclick = () => ..` sets a property; the browser calls it
                let property = def.text.contains(&format!(".{} =", def.name));
                // only what is used by a call, a type, an import or a macro:
                // a constant read as a plain name is not a use the map sees
                let seen_kind = matches!(
                    def.kind.as_str(),
                    "function" | "class" | "interface" | "type" | "macro"
                );
                if !seen_kind
                    || reach_of(file.lang, def) == Reach::File
                    || called_by_name(&def.name)
                    || property
                {
                    continue;
                }
                // used by no other file, and nowhere in its own but where defined
                if self.other_users(&def.name, i) == 0 && file.lines_of(&def.name).is_empty() {
                    found.push((i, def));
                }
            }
        }
        if found.is_empty() {
            return "Every definition other files could use is used somewhere the map reads."
                .to_string();
        }
        let mut out = format!(
            "{} functions, classes and types other files could use are called or named nowhere the map reads. Check each before deleting it: one passed as a value, called by a framework by its name, used by a library's users, a script, or a language the map does not read is not seen.\n",
            found.len()
        );
        for (i, def) in found.iter().take(limit) {
            out.push_str(&format!("  {} ({})\n", self.line_of(*i, def), def.kind));
        }
        if found.len() > limit {
            out.push_str(&format!("  and {} more\n", found.len() - limit));
        }
        out
    }

    fn packages(&self, limit: usize) -> String {
        if self.files.is_empty() {
            return "No source files are in the map.".to_string();
        }
        let name = |path: &str| -> String {
            match folder(path) {
                "" => "(top folder)".to_string(),
                dir => dir.to_string(),
            }
        };
        let mut files: BTreeMap<String, usize> = BTreeMap::new();
        let mut defs: BTreeMap<String, usize> = BTreeMap::new();
        let mut weight: BTreeMap<String, f64> = BTreeMap::new();
        // folder to folder, with the files on the using side
        let mut uses: BTreeMap<String, BTreeMap<String, BTreeSet<usize>>> = BTreeMap::new();
        for (i, file) in self.files.iter().enumerate() {
            let here = name(&file.path);
            *files.entry(here.clone()).or_default() += 1;
            *defs.entry(here.clone()).or_default() += file.defs.len();
            *weight.entry(here.clone()).or_default() += self.rank[i];
            for &j in self.uses[i].keys() {
                let there = name(&self.files[j].path);
                if there != here {
                    uses.entry(here.clone())
                        .or_default()
                        .entry(there)
                        .or_default()
                        .insert(i);
                }
            }
        }
        let mut order: Vec<&String> = files.keys().collect();
        order.sort_by(|a, b| weight[*b].total_cmp(&weight[*a]).then(a.cmp(b)));
        let mut out = format!("{} folders, most used first.\n", order.len());
        for dir in order.iter().take(limit) {
            out.push_str(&format!(
                "\n{dir} ({} files, {} definitions)\n",
                files[*dir], defs[*dir]
            ));
            let list = |map: Vec<(&String, usize)>| -> String {
                let mut map = map;
                map.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
                let shown: Vec<String> = map
                    .iter()
                    .take(NAMES_SHOWN)
                    .map(|(dir, n)| format!("{dir} ({n})"))
                    .collect();
                let more = if map.len() > NAMES_SHOWN {
                    format!(" and {} more", map.len() - NAMES_SHOWN)
                } else {
                    String::new()
                };
                format!("{}{more}", shown.join(", "))
            };
            let out_of: Vec<(&String, usize)> = uses
                .get(*dir)
                .map(|to| to.iter().map(|(dir, by)| (dir, by.len())).collect())
                .unwrap_or_default();
            let into: Vec<(&String, usize)> = uses
                .iter()
                .filter_map(|(from, to)| to.get(*dir).map(|by| (from, by.len())))
                .collect();
            if !out_of.is_empty() {
                out.push_str(&format!("  uses: {}\n", list(out_of)));
            }
            if !into.is_empty() {
                out.push_str(&format!("  used by: {}\n", list(into)));
            }
        }
        if order.len() > limit {
            out.push_str(&format!("\nand {} more folders\n", order.len() - limit));
        }
        out
    }

    fn symbols(&self, kind: Option<&str>, limit: usize) -> String {
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for file in &self.files {
            for def in &file.defs {
                *kinds.entry(def.kind.as_str()).or_default() += 1;
            }
        }
        let list: Vec<String> = kinds.iter().map(|(k, n)| format!("{k} {n}")).collect();
        let Some(kind) = kind else {
            return format!("Give a `kind`. The kinds here: {}.", list.join(", "));
        };
        let mut found: Vec<(usize, usize, &Def)> = Vec::new();
        for (i, file) in self.files.iter().enumerate() {
            for def in file.defs.iter().filter(|def| def.kind == kind) {
                found.push((self.other_users(&def.name, i), i, def));
            }
        }
        if found.is_empty() {
            return format!(
                "No definition of kind `{kind}`. The kinds here: {}.",
                list.join(", ")
            );
        }
        found.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(self.files[a.1].path.cmp(&self.files[b.1].path))
                .then(a.2.line.cmp(&b.2.line))
        });
        let mut out = format!(
            "{} definitions of kind `{kind}`, most used first.\n",
            found.len()
        );
        for (users, i, def) in found.iter().take(limit) {
            out.push_str(&format!(
                "  {} (used in {users} other files)\n",
                self.line_of(*i, def)
            ));
        }
        if found.len() > limit {
            out.push_str(&format!("  and {} more\n", found.len() - limit));
        }
        out
    }

    /// The definitions of a name, best ranked file first.
    fn definitions(&self, name: &str) -> Vec<(usize, &Def)> {
        let files = self.by_rank(self.definers.get(name).map(Vec::as_slice).unwrap_or(&[]));
        files
            .into_iter()
            .flat_map(|i| {
                self.files[i]
                    .defs
                    .iter()
                    .filter(move |def| def.name == name)
                    .map(move |def| (i, def))
            })
            .collect()
    }

    fn call_graph(&self, name: &str) -> String {
        let defs = self.definitions(name);
        if defs.is_empty() {
            return self.find(name);
        }
        let mut out = String::new();
        for (i, def) in defs.iter().take(5) {
            let file = &self.files[*i];
            let family = file.lang.family();
            out.push_str(&format!("{} ({})\n", self.line_of(*i, def), def.kind));
            // callers: each use of the name, by the definition it is in
            let mut callers: BTreeMap<&str, Vec<String>> = BTreeMap::new();
            for &j in self.users.get(name).map(Vec::as_slice).unwrap_or(&[]) {
                let user = &self.files[j];
                if user.lang.family() != family {
                    continue;
                }
                for line in user.lines_of(name) {
                    let caller = user
                        .enclosing(line)
                        .map(|d| d.name.clone())
                        .unwrap_or_else(|| "top level".to_string());
                    callers
                        .entry(user.path.as_str())
                        .or_default()
                        .push(format!("{caller} ({line})"));
                }
            }
            if callers.is_empty() {
                out.push_str("  Called from: nowhere the map reads.\n");
            } else {
                out.push_str("  Called from:\n");
                for (path, at) in callers.iter().take(FILES_SHOWN) {
                    let mut at = at.clone();
                    at.dedup();
                    out.push_str(&format!("    {path}: {}\n", at.join(", ")));
                }
                if callers.len() > FILES_SHOWN {
                    out.push_str(&format!(
                        "    and {} more files\n",
                        callers.len() - FILES_SHOWN
                    ));
                }
            }
            // callees: the names used inside its body, where the map can say
            // which definition each is: one in this file, or one in a file
            // this file is linked to. a method called on a value is left
            // out: which type's method it is, the map cannot tell.
            let mut calls: BTreeMap<&str, String> = BTreeMap::new();
            let inside = |lines: &Vec<u32>| lines.iter().any(|l| def.line < *l && *l <= def.end);
            for (used, lines) in &file.refs {
                if used == name || !inside(lines) {
                    continue;
                }
                let own = file.defs.iter().find(|d| &d.name == used);
                let place = match own {
                    Some(d) => Some((*i, d.line)),
                    // where two linked files define it, the one this file
                    // takes the most names from: the module it imports from
                    None => self.uses[*i]
                        .iter()
                        .filter(|(_, names)| names.contains(used))
                        .max_by(|(a, x), (b, y)| {
                            x.len()
                                .cmp(&y.len())
                                .then(self.rank[**a].total_cmp(&self.rank[**b]))
                        })
                        .and_then(|(&k, _)| {
                            let d = self.files[k].defs.iter().find(|d| &d.name == used)?;
                            Some((k, d.line))
                        }),
                };
                if let Some((k, line)) = place {
                    calls.insert(used, format!("{}:{line}", self.files[k].path));
                }
            }
            if calls.is_empty() {
                out.push_str("  Calls: nothing the map can place (methods called on a value are left out).\n");
            } else {
                out.push_str("  Calls (methods called on a value left out):\n");
                for (used, at) in calls.iter().take(FILES_SHOWN) {
                    out.push_str(&format!("    {used} ({at})\n"));
                }
                if calls.len() > FILES_SHOWN {
                    out.push_str(&format!("    and {} more\n", calls.len() - FILES_SHOWN));
                }
            }
        }
        if defs.len() > 5 {
            out.push_str(&format!(
                "and {} more definitions of `{name}`\n",
                defs.len() - 5
            ));
        }
        out
    }

    fn members(&self, name: &str) -> String {
        let defs = self.definitions(name);
        if defs.is_empty() {
            return self.find(name);
        }
        let mut out = String::new();
        for (i, def) in defs.iter().take(5) {
            let file = &self.files[*i];
            out.push_str(&format!("{} ({})\n", self.line_of(*i, def), def.kind));
            let inside: Vec<&Def> = file
                .defs
                .iter()
                .filter(|d| d.line > def.line && d.line <= def.end)
                .collect();
            if inside.is_empty() {
                out.push_str("  Nothing is defined inside it.");
                // a Rust type's methods are in `impl` blocks of their own
                if file.lang == super::Lang::Rust {
                    out.push_str(" In Rust, methods in an `impl` block are not counted.");
                }
                out.push('\n');
            }
            for d in inside {
                out.push_str(&format!("  {}: {} ({})\n", d.line, d.text, d.kind));
            }
        }
        out
    }

    fn search(&self, text: &str, limit: usize) -> String {
        let lower = text.to_lowercase();
        let mut found: Vec<(u8, usize, usize, &Def)> = Vec::new();
        for (i, file) in self.files.iter().enumerate() {
            for def in &file.defs {
                let name = def.name.to_lowercase();
                // the name itself first, then names that start with it, then the rest
                let closeness = if name == lower {
                    0
                } else if name.starts_with(&lower) {
                    1
                } else if name.contains(&lower) {
                    2
                } else {
                    continue;
                };
                found.push((closeness, self.other_users(&def.name, i), i, def));
            }
        }
        if found.is_empty() {
            return format!("No definition's name contains `{text}`.");
        }
        found.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(b.1.cmp(&a.1))
                .then(self.files[a.2].path.cmp(&self.files[b.2].path))
                .then(a.3.line.cmp(&b.3.line))
        });
        let mut out = format!(
            "{} definitions whose name contains `{text}`.\n",
            found.len()
        );
        for (_, _, i, def) in found.iter().take(limit) {
            out.push_str(&format!("  {} ({})\n", self.line_of(*i, def), def.kind));
        }
        if found.len() > limit {
            out.push_str(&format!("  and {} more\n", found.len() - limit));
        }
        out
    }

    fn duplicates(&self, limit: usize) -> String {
        let mut by_name: BTreeMap<(u8, &str), Vec<usize>> = BTreeMap::new();
        for (i, file) in self.files.iter().enumerate() {
            let names: BTreeSet<&str> = file
                .defs
                .iter()
                .filter(|def| def.kind != "method")
                .map(|def| def.name.as_str())
                .collect();
            for name in names {
                by_name
                    .entry((file.lang.family(), name))
                    .or_default()
                    .push(i);
            }
        }
        let mut found: Vec<(&str, Vec<usize>)> = by_name
            .into_iter()
            .filter(|(_, files)| files.len() > 1)
            .map(|((_, name), files)| (name, files))
            .collect();
        if found.is_empty() {
            return "No name is defined in more than one file of a language.".to_string();
        }
        found.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
        let mut out = format!(
            "{} names are defined in more than one file of a language, most files first.\n",
            found.len()
        );
        for (name, files) in found.iter().take(limit) {
            let paths: Vec<&str> = files
                .iter()
                .take(NAMES_SHOWN)
                .map(|&i| self.files[i].path.as_str())
                .collect();
            let more = if files.len() > NAMES_SHOWN {
                format!(" and {} more", files.len() - NAMES_SHOWN)
            } else {
                String::new()
            };
            out.push_str(&format!("  {name}: {}{more}\n", paths.join(", ")));
        }
        if found.len() > limit {
            out.push_str(&format!("  and {} more\n", found.len() - limit));
        }
        out
    }
}
