//! The map as points and lines, for a picture of it, and what the picture
//! says of one file: what it uses, what uses it, the way from one file to
//! another, and how far a change to it reaches.

use super::{not_mapped, visible, Map};
use crate::tools::ToolCtx;
use anyhow::{bail, Result};
use serde::Serialize;
use std::collections::{BTreeSet, HashSet, VecDeque};

/// How many files a picture of the map shows: more points than this and
/// their lines are a blur.
pub const GRAPH_FILES: usize = 300;
/// Names of a file's own given with it, for a box that finds a file by one.
const NODE_NAMES: usize = 6;
/// The most definitions, links and files of a ring told of one file.
const FACTS_DEFS: usize = 40;
const FACTS_LINKS: usize = 40;
const FACTS_NAMES: usize = 40;
const FACTS_PARTNERS: usize = 8;
const RINGS: usize = 4;
const RING_FILES: usize = 60;

/// The best ranked files of a map and the links between them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Graph {
    /// files the map holds
    pub files: usize,
    /// files read, ranked below the most the map keeps, and dropped
    pub cut: usize,
    /// files found past the most one map reads
    pub left_out: usize,
    /// the most files the map keeps
    pub limit: usize,
    /// the best ranked first
    pub nodes: Vec<Node>,
    /// `[from, to, kind]`: node `from` uses node `to`. kind 1 where `from`
    /// imports `to`, 0 where only a name's spelling says so
    pub edges: Vec<(usize, usize, u8)>,
}

/// One file of the map.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub path: String,
    pub lang: &'static str,
    /// its share of all the rank in the map
    pub rank: f64,
    /// files that use it, shown here or not
    pub used_by: usize,
    /// files it uses, shown here or not
    pub uses: usize,
    /// names it defines
    pub defs: usize,
    /// the names of its main definitions
    pub names: Vec<String>,
    /// changed in the last day
    pub recent: bool,
}

/// What the map holds on one file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileFacts {
    pub path: String,
    pub lang: &'static str,
    /// its place among the map's files, the best ranked first, from 1
    pub place: usize,
    /// files in the map
    pub files: usize,
    /// changed in the last day
    pub recent: bool,
    /// what it defines, the definitions others use most first
    pub defines: Vec<Defined>,
    /// how many it defines, listed here or not
    pub defines_count: usize,
    /// the files it uses, the best ranked first
    pub uses: Vec<Link>,
    /// the files that use it, the best ranked first
    pub used_by: Vec<Link>,
    /// how many it uses and is used by, listed here or not
    pub uses_count: usize,
    pub used_by_count: usize,
    /// files that depend on it through any number of steps
    pub reach: usize,
    /// the files git's history says change with it
    pub changes_with: Vec<Together>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Defined {
    pub name: String,
    pub kind: String,
    pub line: u32,
}

/// A file at the other end of a link, and the names the link is made of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    pub path: String,
    pub names: Vec<String>,
    /// 1 where an import says so, 0 where only a name's spelling does
    pub kind: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Together {
    pub path: String,
    /// commits that changed both
    pub times: u32,
    /// it is a file of the map. one that is not, as one past the map's
    /// limit or in no language the map reads, can be named and not asked of
    pub mapped: bool,
}

/// The way from one file to another, a link at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trace {
    /// from the first file to the last. empty where no chain of links joins them
    pub hops: Vec<String>,
    /// `uses`: each file uses the next. `used_by`: each is used by the next.
    pub way: &'static str,
}

/// How far a change to a file reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reached {
    /// the files that use it, then the files that use those, and so on
    pub rings: Vec<Vec<String>>,
    /// how many files each of those rings has, listed there or not
    pub counts: Vec<usize>,
    /// every file that depends on it, through any number of steps
    pub all: usize,
}

/// What the map of a folder holds on one of its files. Of the files git's
/// history names, only those the folder's rules let be read.
pub fn file_facts(ctx: &ToolCtx, path: &str) -> Result<FileFacts> {
    Map::build(ctx)?.facts(path, &|rel| visible(ctx, rel))
}

/// The chain of links from one file of a folder's map to another.
pub fn trace(ctx: &ToolCtx, from: &str, to: &str) -> Result<Trace> {
    Map::build(ctx)?.trace(from, to)
}

/// The files of a folder's map a change to one of them reaches.
pub fn reached(ctx: &ToolCtx, path: &str) -> Result<Reached> {
    Map::build(ctx)?.reached(path)
}

impl Map {
    /// The `most` best ranked files and the links among them. A link is one
    /// the map trusts: an import, or a name only one file defines. Links to
    /// files past `most` are left out; a file's counts still tell of them.
    pub fn graph(&self, most: usize) -> Graph {
        let shown: Vec<usize> = self.order.iter().copied().take(most).collect();
        // where each shown file stands among the nodes
        let mut place = vec![usize::MAX; self.files.len()];
        for (at, &file) in shown.iter().enumerate() {
            place[file] = at;
        }
        let all: f64 = self.rank.iter().sum();
        let nodes = shown
            .iter()
            .map(|&i| {
                let mut names: Vec<String> = Vec::new();
                for def in self.ranked_defs(i) {
                    if names.len() == NODE_NAMES {
                        break;
                    }
                    if !names.contains(&def.name) {
                        names.push(def.name.clone());
                    }
                }
                Node {
                    path: self.files[i].path.clone(),
                    lang: self.files[i].lang.name(),
                    rank: if all > 0.0 { self.rank[i] / all } else { 0.0 },
                    used_by: self.used_by[i].len(),
                    uses: self.uses[i].len(),
                    defs: self.files[i].defs.len(),
                    names,
                    recent: self.files[i].recent,
                }
            })
            .collect();
        let mut edges = Vec::new();
        for (from, &i) in shown.iter().enumerate() {
            for &j in self.uses[i].keys() {
                if place[j] != usize::MAX {
                    edges.push((from, place[j], u8::from(self.proven[i].contains(&j))));
                }
            }
        }
        // in one order every time: by the file that uses, then the one used
        edges.sort_unstable();
        Graph {
            files: self.files.len(),
            cut: self.cut,
            left_out: self.left_out,
            limit: self.limit,
            nodes,
            edges,
        }
    }

    fn mapped(&self, path: &str) -> Result<usize> {
        match self.index_of(path) {
            Some(i) => Ok(i),
            None => bail!("{}", not_mapped(path)),
        }
    }

    /// What the map holds on one file, drawn in the picture or not. `see`
    /// says whether a file git's history names may be shown.
    pub fn facts(&self, path: &str, see: &dyn Fn(&str) -> bool) -> Result<FileFacts> {
        let i = self.mapped(path)?;
        let file = &self.files[i];
        let link = |other: usize, from: usize, to: usize| Link {
            path: self.files[other].path.clone(),
            names: self.uses[from][&to]
                .iter()
                .take(FACTS_NAMES)
                .cloned()
                .collect(),
            kind: u8::from(self.proven[from].contains(&to)),
        };
        let uses: Vec<usize> = self.uses[i].keys().copied().collect();
        let used_by: Vec<usize> = self.used_by[i].iter().copied().collect();
        let defines = self.ranked_defs(i);
        Ok(FileFacts {
            path: file.path.clone(),
            lang: file.lang.name(),
            place: self.order.iter().position(|&at| at == i).unwrap_or(0) + 1,
            files: self.files.len(),
            recent: file.recent,
            defines_count: defines.len(),
            defines: defines
                .into_iter()
                .take(FACTS_DEFS)
                .map(|def| Defined {
                    name: def.name.clone(),
                    kind: def.kind.clone(),
                    line: def.line,
                })
                .collect(),
            uses: self
                .by_rank(&uses)
                .into_iter()
                .take(FACTS_LINKS)
                .map(|j| link(j, i, j))
                .collect(),
            used_by: self
                .by_rank(&used_by)
                .into_iter()
                .take(FACTS_LINKS)
                .map(|j| link(j, j, i))
                .collect(),
            uses_count: uses.len(),
            used_by_count: used_by.len(),
            reach: self.depend_in_all(i),
            changes_with: self
                .history
                .partners
                .get(&file.path)
                .map(|partners| {
                    partners
                        .iter()
                        .filter(|partner| see(&partner.path))
                        .take(FACTS_PARTNERS)
                        .map(|partner| Together {
                            path: partner.path.clone(),
                            times: partner.together,
                            mapped: self.index_of(&partner.path).is_some(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    /// The shortest chain of links from one file to another: by what each
    /// uses, and where there is none, by what each is used by.
    pub fn trace(&self, from: &str, to: &str) -> Result<Trace> {
        let (a, b) = (self.mapped(from)?, self.mapped(to)?);
        let paths = |chain: Vec<usize>| -> Vec<String> {
            chain
                .into_iter()
                .map(|i| self.files[i].path.clone())
                .collect()
        };
        if let Some(chain) = self.chain(a, b) {
            return Ok(Trace {
                hops: paths(chain),
                way: "uses",
            });
        }
        // the other way: `to` uses ... uses `from`, told from `from` on
        if let Some(mut chain) = self.chain(b, a) {
            chain.reverse();
            return Ok(Trace {
                hops: paths(chain),
                way: "used_by",
            });
        }
        Ok(Trace {
            hops: Vec::new(),
            way: "",
        })
    }

    /// The fewest links from `from` to `to`, each file using the next.
    fn chain(&self, from: usize, to: usize) -> Option<Vec<usize>> {
        if from == to {
            return Some(vec![from]);
        }
        let mut came_from: Vec<Option<usize>> = vec![None; self.files.len()];
        let mut seen: HashSet<usize> = HashSet::from([from]);
        let mut next: VecDeque<usize> = VecDeque::from([from]);
        while let Some(at) = next.pop_front() {
            for &j in self.uses[at].keys() {
                if !seen.insert(j) {
                    continue;
                }
                came_from[j] = Some(at);
                if j == to {
                    let mut chain = vec![to];
                    let mut back = to;
                    while let Some(before) = came_from[back] {
                        chain.push(before);
                        back = before;
                    }
                    chain.reverse();
                    return Some(chain);
                }
                next.push_back(j);
            }
        }
        None
    }

    /// The files a change to one file reaches, a step at a time: those that
    /// use it, those that use them, and so on. It is what may be reached,
    /// not what will break.
    pub fn reached(&self, path: &str) -> Result<Reached> {
        let i = self.mapped(path)?;
        let mut seen: HashSet<usize> = HashSet::from([i]);
        let mut rings: Vec<Vec<String>> = Vec::new();
        let mut counts: Vec<usize> = Vec::new();
        let mut ring: Vec<usize> = vec![i];
        while rings.len() < RINGS {
            let mut next: BTreeSet<usize> = BTreeSet::new();
            for &at in &ring {
                for &user in &self.used_by[at] {
                    if seen.insert(user) {
                        next.insert(user);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            ring = self.by_rank(&next.into_iter().collect::<Vec<_>>());
            counts.push(ring.len());
            rings.push(
                ring.iter()
                    .take(RING_FILES)
                    .map(|&j| self.files[j].path.clone())
                    .collect(),
            );
        }
        Ok(Reached {
            rings,
            counts,
            all: self.depend_in_all(i),
        })
    }
}
