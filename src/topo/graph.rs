//! The map as points and lines, for a picture of it.

use super::Map;
use serde::Serialize;

/// How many files a picture of the map shows: more points than this and
/// their lines are a blur.
pub const GRAPH_FILES: usize = 300;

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
    /// `[from, to]`: node `from` uses a name node `to` defines
    pub edges: Vec<(usize, usize)>,
}

/// One file of the map.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub path: String,
    /// its share of all the rank in the map
    pub rank: f64,
    /// files that use it, shown here or not
    pub used_by: usize,
    /// files it uses, shown here or not
    pub uses: usize,
    /// names it defines
    pub defs: usize,
    /// changed in the last day
    pub recent: bool,
}

impl Map {
    /// The `most` best ranked files and the links among them. A link is one
    /// the map trusts: a name used that few files define, and not as a
    /// method. Links to files past `most` are left out; a file's counts
    /// still tell of them.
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
            .map(|&i| Node {
                path: self.files[i].path.clone(),
                rank: if all > 0.0 { self.rank[i] / all } else { 0.0 },
                used_by: self.used_by[i].len(),
                uses: self.uses[i].len(),
                defs: self.files[i].defs.len(),
                recent: self.files[i].recent,
            })
            .collect();
        let mut edges = Vec::new();
        for (from, &i) in shown.iter().enumerate() {
            for &j in self.uses[i].keys() {
                if place[j] != usize::MAX {
                    edges.push((from, place[j]));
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
}
