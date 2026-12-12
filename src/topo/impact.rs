//! `topo_impact`: what a change to one file reaches.

use super::{visible, Map, FILES_SHOWN, NAMES_SHOWN};
use crate::effects::Effect;
use crate::tools::{rel_display, resolve_read, Tool, ToolCtx};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

pub struct Impact;

/// The kinds of answer, as the tool takes them.
const ACTIONS: [&str; 4] = ["dependents", "dependencies", "changes_with", "blast_radius"];

impl Tool for Impact {
    fn name(&self) -> &str {
        "topo_impact"
    }
    fn description(&self) -> &str {
        "What a change to one file reaches, from the code map and git's history. `dependents`: the files that use it, with the names they take. `dependencies`: the files it uses. `changes_with`: the files that changed in the same commits more often than chance. `blast_radius`: everything that depends on it, directly or through others, by how many steps away, and the files that change with it. Check it before changing a file many others use."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": {"type": "string", "description": "A file, relative to the workspace root."},
                "action": {"type": "string", "enum": ACTIONS, "description": "Which answer. Defaults to blast_radius."}
            },
            "required": ["file"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let Some(rel) = args.get("file").and_then(Value::as_str) else {
            bail!("give `file`");
        };
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("blast_radius");
        if !ACTIONS.contains(&action) {
            bail!("`action` takes {}, got `{action}`", ACTIONS.join(", "));
        }
        let path = rel_display(ctx, &resolve_read(ctx, rel)?);
        let map = Map::build(ctx)?;
        let Some(i) = map.index_of(&path) else {
            return Ok(map.describe_file(&path, |_| false));
        };
        let see = |rel: &str| visible(ctx, rel);
        Ok(match action {
            "dependents" => map.dependents(i),
            "dependencies" => map.dependencies(i),
            "changes_with" => {
                let file = &map.files[i];
                let said = map.history_of(&file.path, file.changes, see);
                if said.is_empty() {
                    format!(
                        "{} is not in a git repository, so there is no history.",
                        file.path
                    )
                } else {
                    format!("{}{said}", file.path)
                }
            }
            _ => map.blast_radius(i, see),
        })
    }
}

impl Map {
    fn dependents(&self, i: usize) -> String {
        let used_by: Vec<usize> = self.used_by[i].iter().copied().collect();
        format!(
            "{} ({})\n{}",
            self.files[i].path,
            self.used_by_words(i),
            self.links("Used by", &self.by_rank(&used_by), |j| &self.uses[j][&i])
        )
    }

    fn dependencies(&self, i: usize) -> String {
        let uses: Vec<usize> = self.uses[i].keys().copied().collect();
        format!(
            "{}\n{}",
            self.files[i].path,
            self.links("Uses", &self.by_rank(&uses), |j| &self.uses[i][&j])
        )
    }

    /// The files that depend on file `i`, step by step outward, and those
    /// git says change with it.
    fn blast_radius(&self, i: usize, visible: impl Fn(&str) -> bool) -> String {
        let file = &self.files[i];
        let mut out = format!("{} ({})\n", file.path, self.used_by_words(i));
        // rings outward: the files that use it, then the files that use those
        let mut seen: HashSet<usize> = HashSet::from([i]);
        let mut rings: Vec<Vec<usize>> = vec![vec![i]];
        loop {
            let mut next: BTreeSet<usize> = BTreeSet::new();
            for &at in rings.last().expect("a ring") {
                for &user in &self.used_by[at] {
                    if seen.insert(user) {
                        next.insert(user);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            rings.push(self.by_rank(&next.into_iter().collect::<Vec<_>>()));
        }
        if rings.len() == 1 {
            out.push_str("\nNo other file depends on it.\n");
        }
        let mut shown = 0;
        for step in 1..rings.len() {
            let ring = &rings[step];
            if shown >= FILES_SHOWN {
                // the rest by count only, so the answer stays short
                let rest: usize = rings[step..].iter().map(Vec::len).sum();
                out.push_str(&format!(
                    "\nAnd {rest} more files, up to {} steps away.\n",
                    rings.len() - 1
                ));
                break;
            }
            let title = if step == 1 {
                "Uses it directly".to_string()
            } else {
                format!("{step} steps away")
            };
            out.push_str(&format!("\n{title} ({}):\n", ring.len()));
            for (k, &j) in ring.iter().enumerate() {
                if shown >= FILES_SHOWN {
                    out.push_str(&format!("  and {} more\n", ring.len() - k));
                    break;
                }
                shown += 1;
                // what it takes from the ring before it
                let names: BTreeSet<&str> = rings[step - 1]
                    .iter()
                    .filter_map(|at| self.uses[j].get(at))
                    .flatten()
                    .map(String::as_str)
                    .collect();
                let list: Vec<&str> = names.iter().take(NAMES_SHOWN).copied().collect();
                let more = if names.len() > NAMES_SHOWN {
                    format!(" and {} more", names.len() - NAMES_SHOWN)
                } else {
                    String::new()
                };
                // imported, with none of its names matched
                let taken = if names.is_empty() {
                    "imported".to_string()
                } else {
                    list.join(", ")
                };
                out.push_str(&format!("  {}: {taken}{more}\n", self.files[j].path));
            }
        }
        out.push_str(&self.history_of(&file.path, file.changes, visible));
        out
    }
}
