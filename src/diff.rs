//! What changed in a text, line by line: for showing a person what the
//! agent did to a file since a save point.

use serde::Serialize;

/// One line of a comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "text", rename_all = "snake_case")]
pub enum Line {
    Same(String),
    Added(String),
    Removed(String),
}

/// A run of changed lines with the unchanged ones around it, and where it
/// begins in each text, counting lines from one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hunk {
    pub before_start: usize,
    pub after_start: usize,
    pub lines: Vec<Line>,
}

/// Past this many lines added and removed the shortest comparison is not
/// looked for: the part that differs is given as taken out and put in whole.
/// The search costs time and memory that grow with the square of this.
const MAX_EDITS: usize = 1000;

/// The lines of `before` and `after` in order, each marked as kept, added
/// or removed, with as few marked as changed as there can be.
pub fn lines(before: &str, after: &str) -> Vec<Line> {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    // most changes sit in the middle of a file: what the two share at
    // either end needs no search
    let mut head = 0;
    while head < a.len() && head < b.len() && a[head] == b[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < a.len() - head
        && tail < b.len() - head
        && a[a.len() - 1 - tail] == b[b.len() - 1 - tail]
    {
        tail += 1;
    }
    let (mid_a, mid_b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut out: Vec<Line> = a[..head]
        .iter()
        .map(|line| Line::Same(line.to_string()))
        .collect();
    match shortest(mid_a, mid_b) {
        Some(middle) => out.extend(middle),
        None => {
            out.extend(mid_a.iter().map(|line| Line::Removed(line.to_string())));
            out.extend(mid_b.iter().map(|line| Line::Added(line.to_string())));
        }
    }
    out.extend(
        a[a.len() - tail..]
            .iter()
            .map(|line| Line::Same(line.to_string())),
    );
    out
}

/// Myers' search for the shortest way from `a` to `b`. None when it would
/// take more than [`MAX_EDITS`] lines added and removed.
fn shortest(a: &[&str], b: &[&str]) -> Option<Vec<Line>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 || m == 0 {
        let mut out: Vec<Line> = a
            .iter()
            .map(|line| Line::Removed(line.to_string()))
            .collect();
        out.extend(b.iter().map(|line| Line::Added(line.to_string())));
        return Some(out);
    }
    let limit = ((n + m) as usize).min(MAX_EDITS) as isize;
    let offset = limit + 1;
    // v[k + offset]: how far along `a` the furthest path on diagonal k has come
    let mut v = vec![0isize; (2 * limit + 3) as usize];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    'search: for d in 0..=limit {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let at = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[at - 1] < v[at + 1]) {
                v[at + 1]
            } else {
                v[at - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[at] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'search;
            }
            k += 2;
        }
    }
    let d = found?;
    // back along the path, from the end of both texts to their start
    let (mut x, mut y) = (n, m);
    let mut out = Vec::new();
    for d in (0..=d).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let at = (k + offset) as usize;
        let from = if k == -d || (k != d && v[at - 1] < v[at + 1]) {
            k + 1
        } else {
            k - 1
        };
        let from_x = v[(from + offset) as usize];
        let from_y = from_x - from;
        while x > from_x && y > from_y {
            out.push(Line::Same(a[(x - 1) as usize].to_string()));
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            if x == from_x {
                out.push(Line::Added(b[from_y as usize].to_string()));
            } else {
                out.push(Line::Removed(a[from_x as usize].to_string()));
            }
        }
        x = from_x;
        y = from_y;
    }
    out.reverse();
    Some(out)
}

/// The changed parts of a comparison, each with `context` unchanged lines
/// before and after it. Parts whose surroundings touch are one.
pub fn hunks(lines: &[Line], context: usize) -> Vec<Hunk> {
    let changed: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !matches!(line, Line::Same(_)))
        .map(|(at, _)| at)
        .collect();
    // where each line stands in the two texts
    let mut places = Vec::with_capacity(lines.len());
    let (mut before, mut after) = (1, 1);
    for line in lines {
        places.push((before, after));
        match line {
            Line::Same(_) => {
                before += 1;
                after += 1;
            }
            Line::Removed(_) => before += 1,
            Line::Added(_) => after += 1,
        }
    }
    let mut out: Vec<Hunk> = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    let close = |range: (usize, usize), out: &mut Vec<Hunk>| {
        out.push(Hunk {
            before_start: places[range.0].0,
            after_start: places[range.0].1,
            lines: lines[range.0..range.1].to_vec(),
        });
    };
    for at in changed {
        let (from, to) = (
            at.saturating_sub(context),
            (at + context + 1).min(lines.len()),
        );
        open = match open {
            Some((start, end)) if from <= end => Some((start, to.max(end))),
            Some(range) => {
                close(range, &mut out);
                Some((from, to))
            }
            None => Some((from, to)),
        };
    }
    if let Some(range) = open {
        close(range, &mut out);
    }
    out
}

/// A comparison written the way `diff -u` writes it, for a terminal.
pub fn unified(path: &str, hunks: &[Hunk]) -> String {
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for hunk in hunks {
        let before = hunk
            .lines
            .iter()
            .filter(|line| !matches!(line, Line::Added(_)))
            .count();
        let after = hunk
            .lines
            .iter()
            .filter(|line| !matches!(line, Line::Removed(_)))
            .count();
        // a side with no lines is given by the line before it, as `diff -u`
        // writes it: a new file starts at 0, not at 1
        let start = |start: usize, count: usize| {
            if count == 0 {
                start.saturating_sub(1)
            } else {
                start
            }
        };
        out.push_str(&format!(
            "@@ -{},{before} +{},{after} @@\n",
            start(hunk.before_start, before),
            start(hunk.after_start, after)
        ));
        for line in &hunk.lines {
            let (mark, text) = match line {
                Line::Same(text) => (' ', text),
                Line::Added(text) => ('+', text),
                Line::Removed(text) => ('-', text),
            };
            out.push(mark);
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}
