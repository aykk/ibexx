//! What each file imports, read with a cheap pass over its text, and which
//! files of the map those imports lead to.
//!
//! A link made by a name's spelling alone is a guess: two files that each
//! define `open` both looked used by every file that calls one of them. An
//! import says which file is meant. So each file's imports are read here,
//! and led to files of the map by the path rules of its language. A file
//! an import leads to is `direct`: it is used. A name an import brings is
//! `named`, with the files it is from, or with none where the import leads
//! out of the project: no file is then linked by that name, whoever else
//! spells one that way. The files whose names a file may use without saying
//! where each is from, as the files of its own Go package or a module taken
//! with `*`, are `open`.
//!
//! The pass is over the text, not the syntax tree: imports are written
//! plainly in every language read here, and the tree is read once already
//! for the names. It is not a compiler. A path it cannot follow leads
//! nowhere, and a name it says nothing of links by its spelling as before,
//! where only one file defines it.
//!
//! What is known to be someone else's leads to no file, whatever the
//! project names alike: a module of Python's or Node's own library, a
//! package a `package.json` says the project depends on, a Go path outside
//! the module the file is in, a Rust crate no manifest of the project
//! names. A file is looked for where its language would look, not wherever
//! one of that name happens to be.
//!
//! The files of one package, which see each other with no import, are kept
//! as one number for the package and not as a list in each file: a package
//! of five thousand files is then no more to keep, or to ask, than fifty.

use super::Lang;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

/// One thing a file imports.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Import {
    /// What is imported, as the language writes it.
    pub from: String,
    /// The names it brings into the file. None where it brings a module
    /// itself, or all that is in one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// All that is in it is taken, with no name said: `use a::*`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
}

/// What a file's text says of where its names come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stated {
    pub imports: Vec<Import>,
    /// The package or namespace the file says it is part of.
    pub packages: Vec<String>,
}

/// The most imports kept of one file: a generated file can hold thousands.
const MOST: usize = 600;
/// Where the names a file binds itself are kept, as an import from nowhere:
/// `let pick = ..` makes `pick(..)` a call of the file's own. It starts
/// with a line break, as the one below: no import read here holds one, so
/// no file can import something of this name.
pub const LOCAL: &str = "\nlocal";
/// Where the names a JavaScript or TypeScript module exports are kept. A
/// file that has it is a module: what it does not export, no other file
/// can use.
pub const EXPORTS: &str = "\nexports";
/// How deep a `use` tree is read. Code is not written deeper, and a tree
/// that is has no bottom: read to the end of it, the stack ran out and took
/// the program with it.
const USE_DEPTH: usize = 16;
/// The most of a file one list in brackets is looked for its end in.
const LIST_MOST: usize = 20_000;

/// The names in a list of parameters or of a pattern: `a, b: T = 1, ...rest`,
/// `{ a, b: c }`. What stands before a `:` is a key or the name itself; a
/// name too many does no harm, only one that is also used is kept.
fn listed(list: &str) -> Vec<String> {
    list.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
        .filter(|word| is_name(word) && !word.starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("an import pattern builds")
}

/// The text without its comments. A comment mark inside a string is left:
/// `"http://x"` is no comment. `triple` drops Python's long strings, which
/// hold examples that read like imports.
fn uncommented(source: &str, line: &[&str], block: Option<(&str, &str)>, triple: bool) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    // the quote a string is in, until it closes or its line ends
    let mut quote: Option<char> = None;
    while let Some(c) = rest.chars().next() {
        if let Some(q) = quote {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            if c == '\\' {
                if let Some(next) = rest.chars().next() {
                    out.push(next);
                    rest = &rest[next.len_utf8()..];
                }
            } else if c == q || (c == '\n' && q != '`') {
                quote = None;
            }
            continue;
        }
        if triple && (rest.starts_with("\"\"\"") || rest.starts_with("'''")) {
            let mark = &rest[..3];
            let after = &rest[3..];
            let end = after.find(mark).map_or(after.len(), |at| at + 3);
            // the lines it took stay as lines, so a line's number means the same
            out.extend(after[..end].chars().filter(|c| *c == '\n'));
            rest = &after[end..];
            continue;
        }
        if let Some((open, close)) = block {
            if rest.starts_with(open) {
                let after = &rest[open.len()..];
                let end = after.find(close).map_or(after.len(), |at| at + close.len());
                out.extend(after[..end].chars().filter(|c| *c == '\n'));
                out.push(' ');
                rest = &after[end..];
                continue;
            }
        }
        if line.iter().any(|mark| rest.starts_with(mark)) {
            let end = rest.find('\n').unwrap_or(rest.len());
            rest = &rest[end..];
            continue;
        }
        if matches!(c, '"' | '\'' | '`') {
            quote = Some(c);
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Where the next of a mark is, at or after a place. The places asked for
/// only go forward, so one found is kept until it is passed: a file of
/// lists that are never closed is read to its end once, not once a list.
struct Ahead {
    mark: char,
    /// the place last looked from, and what was found from there
    kept: Option<(usize, Option<usize>)>,
}

impl Ahead {
    fn new(mark: char) -> Ahead {
        Ahead { mark, kept: None }
    }

    fn at(&mut self, text: &str, from: usize) -> Option<usize> {
        match self.kept {
            Some((asked, found)) if asked <= from && found.is_none_or(|at| at >= from) => found,
            _ => {
                let found = text
                    .get(from..)
                    .and_then(|rest| rest.find(self.mark))
                    .map(|at| from + at);
                self.kept = Some((from, found));
                found
            }
        }
    }
}

/// Imports gathered, each path once, with every name it brings.
#[derive(Default)]
struct Gathered {
    imports: BTreeMap<String, BTreeSet<String>>,
    /// the imports that take all that is in a module
    whole: BTreeSet<String>,
    packages: BTreeSet<String>,
}

impl Gathered {
    fn add(&mut self, from: impl Into<String>, names: impl IntoIterator<Item = String>) {
        let from = from.into();
        if from.is_empty() || from.len() > 300 {
            return;
        }
        if self.imports.len() >= MOST && !self.imports.contains_key(&from) {
            return;
        }
        self.imports
            .entry(from)
            .or_default()
            .extend(names.into_iter().filter(|name| is_name(name)));
    }

    fn add_whole(&mut self, from: impl Into<String>) {
        let from = from.into();
        self.add(from.as_str(), []);
        if self.imports.contains_key(&from) {
            self.whole.insert(from);
        }
    }

    fn done(self) -> Stated {
        let whole = self.whole;
        Stated {
            imports: self
                .imports
                .into_iter()
                .map(|(from, names)| Import {
                    whole: whole.contains(&from),
                    from,
                    names: names.into_iter().collect(),
                })
                .collect(),
            packages: self.packages.into_iter().collect(),
        }
    }
}

/// Rust without its comments and with its strings emptied: a test that
/// writes code into a string imports nothing by it. The lines stay as they
/// are.
fn rust_code(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    // the lines of what is skipped, so `^` still means a line's start
    let lines = |out: &mut String, skipped: &str| {
        out.extend(skipped.chars().filter(|c| *c == '\n'));
    };
    let mut at = 0;
    while at < bytes.len() {
        let rest = &source[at..];
        if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if let Some(inside) = rest.strip_prefix("/*") {
            let end = inside.find("*/").map_or(rest.len(), |end| end + 4);
            lines(&mut out, &rest[..end]);
            out.push(' ');
            at += end;
            continue;
        }
        let after_name = at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
        // a raw string: `r"..."`, `r#"..."#`, with a `b` before it or not
        if !after_name && (rest.starts_with('r') || rest.starts_with("br")) {
            let marks = rest.trim_start_matches('b')[1..]
                .bytes()
                .take_while(|b| *b == b'#')
                .count();
            let open = rest.find('r').unwrap_or(0) + 1 + marks;
            if rest[open..].starts_with('"') {
                let close = format!("\"{}", "#".repeat(marks));
                let body = &rest[open + 1..];
                let end = body
                    .find(&close)
                    .map_or(body.len(), |end| end + close.len());
                out.push_str("\"\"");
                lines(&mut out, &body[..end]);
                at += open + 1 + end;
                continue;
            }
        }
        match bytes[at] {
            b'"' => {
                let mut end = 1;
                while end < rest.len() && rest.as_bytes()[end] != b'"' {
                    end += if rest.as_bytes()[end] == b'\\' { 2 } else { 1 };
                }
                let end = (end + 1).min(rest.len());
                out.push_str("\"\"");
                lines(&mut out, &rest[..end]);
                at += end;
            }
            // a character, not a lifetime: `'x'`, or one that is escaped
            b'\'' => {
                let mut inside = rest[1..].chars();
                let first = inside.next();
                let len = match (first, inside.next()) {
                    // the one after the backslash may be a quote itself
                    (Some('\\'), _) => rest
                        .get(3..)
                        .and_then(|after| after.find('\''))
                        .map(|end| end + 4),
                    (Some(c), Some('\'')) => Some(c.len_utf8() + 2),
                    _ => None,
                };
                match len {
                    Some(len) => {
                        out.push_str("' '");
                        at += len.min(rest.len());
                    }
                    None => {
                        out.push('\'');
                        at += 1;
                    }
                }
            }
            _ => {
                let c = rest.chars().next().unwrap_or(' ');
                out.push(c);
                at += c.len_utf8();
            }
        }
    }
    out
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name != "_"
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
}

/// What a file of this language says it imports, and the package it says it
/// is part of.
pub fn read(lang: Lang, source: &str) -> Stated {
    let mut out = Gathered::default();
    match lang {
        Lang::Rust => rust(&rust_code(source), &mut out),
        Lang::Python => python(&uncommented(source, &["#"], None, true), &mut out),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => script(
            &uncommented(source, &["//"], Some(("/*", "*/")), false),
            &mut out,
        ),
        Lang::Go => go(
            &uncommented(source, &["//"], Some(("/*", "*/")), false),
            &mut out,
        ),
        Lang::Java => java(
            &uncommented(source, &["//"], Some(("/*", "*/")), false),
            &mut out,
        ),
        Lang::C | Lang::Cpp => includes(source, &mut out),
        Lang::CSharp => csharp(
            &uncommented(source, &["//"], Some(("/*", "*/")), false),
            &mut out,
        ),
        Lang::Ruby => ruby(&uncommented(source, &["#"], None, false), &mut out),
        Lang::Php => php(
            &uncommented(source, &["//", "#"], Some(("/*", "*/")), false),
            &mut out,
        ),
    }
    out.done()
}

fn rust(text: &str, out: &mut Gathered) {
    static USE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^[ \t]*(?:pub(?:\s*\([^)]*\))?\s+)?use\s+([^;]+);"));
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| re(r"\b([A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+)"));
    static LET: LazyLock<Regex> =
        LazyLock::new(|| re(r"\blet\s+(?:mut\s+)?([a-z_][a-z0-9_]*)\s*[=:]"));
    static HANDED: LazyLock<Regex> = LazyLock::new(|| {
        re(r"\bfn\s+[A-Za-z_][A-Za-z0-9_]*\s*(?:<[^>]*>)?\s*\(([^)]*)\)|\|([^|\n;{}]*)\|")
    });
    // how many modules written out in the file itself a place is inside of
    let inline = inline_modules(text);
    let depth = |at: usize| match inline.partition_point(|(from, _)| *from < at) {
        0 => 0,
        after => inline[after - 1].1,
    };
    for found in USE.captures_iter(text) {
        let at = found.get(0).map_or(0, |all| all.start());
        rust_tree(&found[1], "", depth(at), 0, out);
    }
    // a path written out where it is used: `crate::tools::walker(..)`. it
    // says where the name at its end is from, in the project or outside it
    for found in PATH.find_iter(text) {
        let Some(path) = from_file(found.as_str(), depth(found.start())) else {
            continue;
        };
        let parts: Vec<&str> = path.split("::").take(6).collect();
        // `Type::new` is of a type, which a `use` or the file itself brought
        if parts.len() > 1 && !parts[0].starts_with(|c: char| c.is_uppercase()) {
            out.add(parts.join("::"), []);
        }
    }
    for found in LET.captures_iter(text) {
        out.add(LOCAL, [found[1].to_string()]);
    }
    // what a function or a closure is handed: `fn run(pick: fn(u32))`
    for found in HANDED.captures_iter(text) {
        let list = found
            .get(1)
            .or(found.get(2))
            .map_or("", |list| list.as_str());
        let params = list
            .split(',')
            .filter_map(|param| param.split(':').next())
            .flat_map(listed)
            .filter(|name| {
                name != "mut" && name.starts_with(|c: char| c.is_lowercase() || c == '_')
            });
        out.add(LOCAL, params.collect::<Vec<_>>());
    }
}

/// Where the modules written out in the file itself are, `mod tests { .. }`
/// from its brace to the one that closes it, as the places where the count
/// of them changes: each place, and how many a place after it is inside of.
/// Read in one pass over the file: a file of a thousand modules, each looked
/// for its closing brace from its own start, was read a thousand times.
fn inline_modules(text: &str) -> Vec<(usize, usize)> {
    static INLINE: LazyLock<Regex> = LazyLock::new(|| re(r"\bmod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{"));
    let mut starts = INLINE
        .find_iter(text)
        .map(|found| found.end() - 1)
        .peekable();
    if starts.peek().is_none() {
        return Vec::new();
    }
    let mut changes: Vec<(usize, usize)> = Vec::new();
    // the braces open at each module's own, for the modules a place is inside of
    let mut inside: Vec<usize> = Vec::new();
    let mut open = 0usize;
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'{' => {
                if starts.next_if_eq(&at).is_some() {
                    inside.push(open);
                    changes.push((at, inside.len()));
                }
                open += 1;
            }
            b'}' => {
                open = open.saturating_sub(1);
                if inside.last() == Some(&open) {
                    inside.pop();
                    changes.push((at, inside.len()));
                }
            }
            _ => {}
        }
    }
    changes
}

/// A path as the file's own module would write it, `depth` modules written
/// out in the file further in. There `super` is the file itself: a path
/// that stays inside the file leads to no other, and is none.
fn from_file(path: &str, depth: usize) -> Option<String> {
    if depth == 0 {
        return Some(path.to_string());
    }
    let parts: Vec<&str> = path.split("::").collect();
    let supers = parts.iter().take_while(|part| **part == "super").count();
    if parts[0] == "self" || (1..=depth).contains(&supers) {
        return None;
    }
    Some(parts[depth.min(supers)..].join("::"))
}

/// The leaves of a `use` tree: `a::{b, c::d as e, self, *}`.
fn rust_tree(tree: &str, prefix: &str, depth: usize, level: usize, out: &mut Gathered) {
    if level > USE_DEPTH {
        return;
    }
    let tree = tree.trim();
    if let Some(open) = tree.find('{') {
        let Some(close) = tree.rfind('}') else {
            return;
        };
        if close < open {
            return;
        }
        let head: String = tree[..open].split_whitespace().collect();
        let prefix = format!("{prefix}{head}");
        let inner = &tree[open + 1..close];
        let (mut nested, mut from) = (0usize, 0usize);
        for (at, c) in inner.char_indices() {
            match c {
                '{' => nested += 1,
                '}' => nested = nested.saturating_sub(1),
                ',' if nested == 0 => {
                    rust_tree(&inner[from..at], &prefix, depth, level + 1, out);
                    from = at + 1;
                }
                _ => {}
            }
        }
        rust_tree(&inner[from..], &prefix, depth, level + 1, out);
        return;
    }
    let mut words = tree.split_whitespace();
    let Some(path) = words.next() else {
        return;
    };
    let alias = match (words.next(), words.next()) {
        (Some("as"), Some(alias)) => Some(alias.to_string()),
        _ => None,
    };
    let whole = format!("{prefix}{path}");
    let Some(whole) = from_file(whole.trim_start_matches("::"), depth) else {
        return;
    };
    let whole = whole.as_str();
    let last = |path: &str| path.rsplit("::").next().unwrap_or(path).to_string();
    match path {
        // everything in the module: no name is known
        _ if path == "*" || path.ends_with("::*") => {
            out.add_whole(whole.trim_end_matches('*').trim_end_matches("::"))
        }
        "self" => {
            let module = whole.trim_end_matches("::self");
            out.add(module, [alias.unwrap_or_else(|| last(module))]);
        }
        // one of the language's own crates is kept too: the name it brings
        // is then known to be none of the project's
        _ => {
            let mut names = vec![last(whole)];
            names.extend(alias);
            out.add(whole, names);
        }
    }
}

fn python(text: &str, out: &mut Gathered) {
    // what comes after `import` is read by hand: as one pattern, each line
    // of a list never closed was read to the end of the file for its `)`
    static FROM: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^[ \t]*from[ \t]+(\.*[A-Za-z_][\w.]*|\.+)[ \t]+import[ \t]+"));
    static IMPORT: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*import[ \t]+([^\n]+)"));
    static HANDED: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"\bdef\s+\w+\s*\(([^)]*)\)|\blambda\s+([^:\n]*):|\b(?:for\s+([\w, ]+?)\s+in|as\s+(\w+))\b",
        )
    });
    static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?m)^[ \t]*(?:for[ \t]+)?([A-Za-z_]\w*)[ \t]*(?::[^=\n]+)?(?:=[^=]|[ \t]in[ \t])")
    });
    for found in ASSIGNED.captures_iter(text) {
        out.add(LOCAL, [found[1].to_string()]);
    }
    // what a function is handed, and what `for`, `with` and `except` bind
    for found in HANDED.captures_iter(text) {
        let list = (1..=3)
            .find_map(|n| found.get(n))
            .map_or("", |list| list.as_str());
        let params = list
            .split(',')
            .filter_map(|param| param.split([':', '=']).next())
            .flat_map(listed);
        out.add(LOCAL, params.collect::<Vec<_>>());
    }
    let (mut opens, mut closes) = (Ahead::new('('), Ahead::new(')'));
    let mut at = 0;
    while let Some(found) = FROM.captures_at(text, at) {
        let start = found.get(0).map_or(text.len(), |head| head.end());
        let rest = &text[start..];
        // a list in brackets may run over lines. one that is not closed in
        // reach, or before the next list opens, is its own line and no more
        let listed_to = rest
            .starts_with('(')
            .then(|| closes.at(text, start))
            .flatten()
            .filter(|end| end - start <= LIST_MOST)
            .filter(|end| opens.at(text, start + 1).is_none_or(|open| open > *end));
        let end = match listed_to {
            Some(end) => end + 1,
            None => {
                // to the end of the line, and of each line a `\` carries it on to
                let mut end = start;
                loop {
                    let line = text[end..].find('\n').map_or(text.len(), |at| end + at);
                    let carried = text[end..line].trim_end_matches('\r').ends_with('\\');
                    end = (line + 1).min(text.len());
                    if !carried || line == text.len() {
                        break;
                    }
                }
                end
            }
        };
        at = end.max(start);
        let names = text[start..end]
            .trim()
            .trim_matches(|c| matches!(c, '(' | ')'))
            .replace(['\\', '\n', '\r'], " ");
        let mut bound = Vec::new();
        for part in names.split(',') {
            let mut words = part.split_whitespace();
            let Some(name) = words.next().filter(|name| *name != "*") else {
                continue;
            };
            bound.push(name.to_string());
            if let (Some("as"), Some(alias)) = (words.next(), words.next()) {
                bound.push(alias.to_string());
            }
        }
        out.add(&found[1], bound);
        if at >= text.len() {
            break;
        }
    }
    for found in IMPORT.captures_iter(text) {
        for part in found[1].split(',') {
            let mut words = part.split_whitespace();
            let Some(module) = words.next() else {
                continue;
            };
            if !module
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
            {
                continue;
            }
            // what the file calls it by: its alias, or its parts, as in
            // `a.b.run()`
            let handles: Vec<String> = match (words.next(), words.next()) {
                (Some("as"), Some(alias)) => vec![alias.to_string()],
                _ => module.split('.').map(str::to_string).collect(),
            };
            out.add(module, handles);
        }
    }
}

fn script(text: &str, out: &mut Gathered) {
    static FROM: LazyLock<Regex> = LazyLock::new(|| {
        re(r#"\bimport\s+(?:type\s+)?([\w$*\s{},]+?)\s*from\s*['"]([^'"\n]+)['"]"#)
    });
    static AGAIN: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r#"\bexport\s+(?:type\s+)?(\*(?:\s+as\s+[\w$]+)?|\{[^}]*\})\s*from\s*['"]([^'"\n]+)['"]"#,
        )
    });
    static BARE: LazyLock<Regex> = LazyLock::new(|| re(r#"\bimport\s*['"]([^'"\n]+)['"]"#));
    static CALLED: LazyLock<Regex> =
        LazyLock::new(|| re(r#"\b(?:require|import)\s*\(\s*['"]([^'"\n]+)['"]\s*\)"#));
    static REQUIRED: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r#"\b(?:const|let|var)\s+([\w$]+|\{[^}]*\})\s*=\s*require\s*\(\s*['"]([^'"\n]+)['"]\s*\)"#,
        )
    });
    // `const a`, `const { a, b: c } = ..`, `(a, b) =>`, `a =>`, `catch (e)`
    static DECLARED: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"\b(?:const|let|var)\s+(?:([A-Za-z_$][\w$]*)|[\{\[]([^=;]*?)[\}\]]\s*=)|\(([^()]*)\)\s*(?::[^=>{;()]+)?=>|([A-Za-z_$][\w$]*)\s*=>|\bcatch\s*\(([^()]*)\)",
        )
    });
    static FUNCTION: LazyLock<Regex> = LazyLock::new(|| re(r"\bfunction\b[^({;=]*\("));
    // `export { a, b as c }`, `export default a`, and the ways of CommonJS
    static LISTED: LazyLock<Regex> =
        LazyLock::new(|| re(r"\bexport\s*(?:type\s*)?\{([^}]*)\}(\s*from\b)?"));
    static HANDS: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?m)\bexport\s+default\s+([A-Za-z_$][\w$]*)\s*(?:;|$)|\bmodule\.exports\s*=\s*\{([^}]*)\}|\b(?:module\.)?exports\.([A-Za-z_$][\w$]*)\s*=",
        )
    });
    static MODULE: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r#"(?m)^\s*(?:import\b|export\b)|\brequire\s*\(\s*['"]|\bmodule\.exports\b|\bexports\.[A-Za-z_$]"#,
        )
    });
    // all that a module gives is known only where each export is a name
    static WHOLE: LazyLock<Regex> =
        LazyLock::new(|| re(r"\bmodule\.exports\s*=\s*[^\s{=]|\bexport\s*="));
    if MODULE.is_match(text) && !WHOLE.is_match(text) {
        out.add(EXPORTS, []);
        let named = |list: &str| listed(list).into_iter().filter(|name| name != "as");
        for found in LISTED.captures_iter(text) {
            // with `from` it hands on another file's names, read below
            if found.get(2).is_none() {
                out.add(EXPORTS, named(&found[1]));
            }
        }
        for found in HANDS.captures_iter(text) {
            let names = (1..=3)
                .find_map(|n| found.get(n))
                .map_or("", |m| m.as_str());
            out.add(EXPORTS, named(names));
        }
    }
    for found in FROM.captures_iter(text) {
        let mut bound = Vec::new();
        for part in found[1].replace(['{', '}'], ",").split(',') {
            let mut words = part.split_whitespace().filter(|word| *word != "type");
            let Some(name) = words.next() else {
                continue;
            };
            if !matches!(name, "*" | "default") {
                bound.push(name.to_string());
            }
            if let (Some("as"), Some(alias)) = (words.next(), words.next()) {
                bound.push(alias.to_string());
            }
        }
        out.add(&found[2], bound);
    }
    // `export { a, b as c } from "./x"` hands names on, `export * from` all
    for found in AGAIN.captures_iter(text) {
        if found[1].starts_with('*') {
            out.add_whole(&found[2]);
            continue;
        }
        let handed = found[1]
            .replace(['{', '}'], ",")
            .split(',')
            .flat_map(|part| {
                part.split_whitespace()
                    .filter(|word| !matches!(*word, "as" | "type" | "default"))
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        out.add(&found[2], handed);
    }
    for pattern in [&BARE, &CALLED] {
        for found in pattern.captures_iter(text) {
            out.add(&found[1], []);
        }
    }
    // `const fs = require("fs")` and `const { a, b } = require("./x")`
    for found in REQUIRED.captures_iter(text) {
        let bound = found[1]
            .replace(['{', '}'], ",")
            .split(',')
            // `a: b` takes `a` and calls it `b`
            .flat_map(|part| part.split(':').map(|name| name.trim().to_string()))
            .collect::<Vec<_>>();
        out.add(&found[2], bound);
    }
    for found in DECLARED.captures_iter(text) {
        let Some(bound) = (1..=5).find_map(|n| found.get(n)) else {
            continue;
        };
        // of `a: b` and of `a: Type`, both are kept: only one the file
        // goes on to use matters
        out.add(LOCAL, listed(bound.as_str()));
    }
    // what a function is handed, to the bracket that closes the list: a
    // parameter's type may hold brackets of its own
    for found in FUNCTION.find_iter(text) {
        let from = found.end();
        let mut open = 1usize;
        let end = text[from..].char_indices().take(4000).find_map(|(at, c)| {
            match c {
                '(' => open += 1,
                ')' => open -= 1,
                _ => {}
            }
            (open == 0).then_some(at)
        });
        if let Some(end) = end {
            out.add(LOCAL, listed(&text[from..from + end]));
        }
    }
}

fn go(text: &str, out: &mut Gathered) {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)\bimport\s*\((.*?)\)"));
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)([\w.]+[ \t]+)?"([^"\n]+)""#));
    static SINGLE: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?m)^[ \t]*import\s+([\w.]+\s+)?"([^"\n]+)""#));
    // the name the package goes by in the file: the one given, or the last
    // part of its path
    let mut add = |alias: Option<&str>, path: &str| {
        let handle = match alias.map(str::trim) {
            Some("_") | Some(".") => None,
            Some(alias) => Some(alias),
            None => path.rsplit('/').next(),
        };
        out.add(path, handle.map(str::to_string));
    };
    for block in BLOCK.captures_iter(text) {
        for found in QUOTED.captures_iter(&block[1]) {
            add(found.get(1).map(|alias| alias.as_str()), &found[2]);
        }
    }
    for found in SINGLE.captures_iter(text) {
        add(found.get(1).map(|alias| alias.as_str()), &found[2]);
    }
}

fn java(text: &str, out: &mut Gathered) {
    static PACKAGE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*package\s+([\w.]+)\s*;"));
    static IMPORT: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^[ \t]*import\s+(?:static\s+)?([\w.]+?)(\.\*)?\s*;"));
    for found in PACKAGE.captures_iter(text) {
        out.packages.insert(found[1].to_string());
    }
    for found in IMPORT.captures_iter(text) {
        let path = &found[1];
        if found.get(2).is_some() {
            out.add(format!("{path}.*"), []);
        } else {
            let last = path.rsplit('.').next().unwrap_or(path).to_string();
            out.add(path, [last]);
        }
    }
}

fn csharp(text: &str, out: &mut Gathered) {
    static NAMESPACE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*namespace\s+([\w.]+)"));
    static USING: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?m)^[ \t]*(?:global\s+)?using\s+(?:static\s+)?(?:\w+\s*=\s*)?([\w.]+)\s*;")
    });
    for found in NAMESPACE.captures_iter(text) {
        out.packages.insert(found[1].to_string());
    }
    for found in USING.captures_iter(text) {
        out.add(&found[1], []);
    }
}

fn php(text: &str, out: &mut Gathered) {
    static NAMESPACE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^[ \t]*namespace\s+([\w\\]+)\s*[;{]"));
    static USE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^[ \t]*use\s+(?:function\s+|const\s+)?([^;()$]+);"));
    static FILE: LazyLock<Regex> = LazyLock::new(|| {
        re(r#"\b(?:require|include)(?:_once)?\s*\(?\s*(?:__DIR__\s*\.\s*)?['"]([^'"\n]+)['"]"#)
    });
    for found in NAMESPACE.captures_iter(text) {
        out.packages.insert(found[1].trim_matches('\\').to_string());
    }
    for found in USE.captures_iter(text) {
        let list = &found[1];
        // `A\B\{C, D as E}` is `A\B\C` and `A\B\D`
        let (prefix, parts) = match (list.find('{'), list.rfind('}')) {
            (Some(open), Some(close)) if open < close => (
                list[..open].split_whitespace().collect::<String>(),
                &list[open + 1..close],
            ),
            _ => (String::new(), list),
        };
        for part in parts.split(',') {
            let mut words = part.split_whitespace();
            let Some(path) = words.next() else {
                continue;
            };
            let whole = format!("{prefix}{path}");
            let whole = whole.trim_matches('\\');
            let mut names = vec![whole.rsplit('\\').next().unwrap_or(whole).to_string()];
            if let (Some("as"), Some(alias)) = (words.next(), words.next()) {
                names.push(alias.to_string());
            }
            out.add(whole, names);
        }
    }
    for found in FILE.captures_iter(text) {
        out.add(format!("file:{}", &found[1]), []);
    }
}

fn ruby(text: &str, out: &mut Gathered) {
    static RELATIVE: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?m)^[ \t]*require_relative\s*\(?\s*['"]([^'"\n]+)['"]"#));
    static REQUIRE: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?m)^[ \t]*(?:require|load)\s*\(?\s*['"]([^'"\n]+)['"]"#));
    for found in RELATIVE.captures_iter(text) {
        let path = &found[1];
        if path.starts_with('.') {
            out.add(path, []);
        } else {
            out.add(format!("./{path}"), []);
        }
    }
    for found in REQUIRE.captures_iter(text) {
        // marked, so it is not taken for a path beside the file
        out.add(format!("lib:{}", &found[1]), []);
    }
}

fn includes(text: &str, out: &mut Gathered) {
    static INCLUDE: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?m)^[ \t]*#[ \t]*include[ \t]*(["<])([^">\n]+)[">]"#));
    for found in INCLUDE.captures_iter(text) {
        if &found[1] == "<" {
            out.add(format!("<{}>", &found[2]), []);
        } else {
            out.add(&found[2], []);
        }
    }
}

/// Whether a file of this name, found beside the source, says where a
/// project's own parts are rooted. Read on the map's walk.
pub fn is_manifest(name: &str) -> bool {
    matches!(name, "Cargo.toml" | "go.mod" | "package.json") || is_script_config(name)
}

/// `tsconfig.json`, `jsconfig.json`, and the ones they are split into or
/// built on: `tsconfig.base.json`, `tsconfig.app.json`.
fn is_script_config(name: &str) -> bool {
    (name.starts_with("tsconfig") || name.starts_with("jsconfig")) && name.ends_with(".json")
}

/// How many configs one is followed through by what it `extends`.
const EXTENDS_STEPS: usize = 3;
/// The most configs followed from one in all. Each is followed once: a
/// config that named itself three hundred times was read three hundred to
/// the fourth times over, and the program died of it.
const EXTENDS_MOST: usize = 32;

/// The modules of Python's own library: `sys.stdlib_module_names` of
/// Python 3.14. An import of one leads to no file of the project.
const PYTHON_STD: [&str; 297] = [
    "__future__",
    "_abc",
    "_aix_support",
    "_android_support",
    "_apple_support",
    "_ast",
    "_ast_unparse",
    "_asyncio",
    "_bisect",
    "_blake2",
    "_bz2",
    "_codecs",
    "_codecs_cn",
    "_codecs_hk",
    "_codecs_iso2022",
    "_codecs_jp",
    "_codecs_kr",
    "_codecs_tw",
    "_collections",
    "_collections_abc",
    "_colorize",
    "_compat_pickle",
    "_contextvars",
    "_csv",
    "_ctypes",
    "_curses",
    "_curses_panel",
    "_datetime",
    "_dbm",
    "_decimal",
    "_elementtree",
    "_frozen_importlib",
    "_frozen_importlib_external",
    "_functools",
    "_gdbm",
    "_hashlib",
    "_heapq",
    "_hmac",
    "_imp",
    "_interpchannels",
    "_interpqueues",
    "_interpreters",
    "_io",
    "_ios_support",
    "_json",
    "_locale",
    "_lsprof",
    "_lzma",
    "_markupbase",
    "_md5",
    "_multibytecodec",
    "_multiprocessing",
    "_opcode",
    "_opcode_metadata",
    "_operator",
    "_osx_support",
    "_overlapped",
    "_pickle",
    "_posixshmem",
    "_posixsubprocess",
    "_py_abc",
    "_py_warnings",
    "_pydatetime",
    "_pydecimal",
    "_pyio",
    "_pylong",
    "_pyrepl",
    "_queue",
    "_random",
    "_remote_debugging",
    "_scproxy",
    "_sha1",
    "_sha2",
    "_sha3",
    "_signal",
    "_sitebuiltins",
    "_socket",
    "_sqlite3",
    "_sre",
    "_ssl",
    "_stat",
    "_statistics",
    "_string",
    "_strptime",
    "_struct",
    "_suggestions",
    "_symtable",
    "_sysconfig",
    "_thread",
    "_threading_local",
    "_tkinter",
    "_tokenize",
    "_tracemalloc",
    "_types",
    "_typing",
    "_uuid",
    "_warnings",
    "_weakref",
    "_weakrefset",
    "_winapi",
    "_wmi",
    "_zoneinfo",
    "_zstd",
    "abc",
    "annotationlib",
    "antigravity",
    "argparse",
    "array",
    "ast",
    "asyncio",
    "atexit",
    "base64",
    "bdb",
    "binascii",
    "bisect",
    "builtins",
    "bz2",
    "cProfile",
    "calendar",
    "cmath",
    "cmd",
    "code",
    "codecs",
    "codeop",
    "collections",
    "colorsys",
    "compileall",
    "compression",
    "concurrent",
    "configparser",
    "contextlib",
    "contextvars",
    "copy",
    "copyreg",
    "csv",
    "ctypes",
    "curses",
    "dataclasses",
    "datetime",
    "dbm",
    "decimal",
    "difflib",
    "dis",
    "doctest",
    "email",
    "encodings",
    "ensurepip",
    "enum",
    "errno",
    "faulthandler",
    "fcntl",
    "filecmp",
    "fileinput",
    "fnmatch",
    "fractions",
    "ftplib",
    "functools",
    "gc",
    "genericpath",
    "getopt",
    "getpass",
    "gettext",
    "glob",
    "graphlib",
    "grp",
    "gzip",
    "hashlib",
    "heapq",
    "hmac",
    "html",
    "http",
    "idlelib",
    "imaplib",
    "importlib",
    "inspect",
    "io",
    "ipaddress",
    "itertools",
    "json",
    "keyword",
    "linecache",
    "locale",
    "logging",
    "lzma",
    "mailbox",
    "marshal",
    "math",
    "mimetypes",
    "mmap",
    "modulefinder",
    "msvcrt",
    "multiprocessing",
    "netrc",
    "nt",
    "ntpath",
    "nturl2path",
    "numbers",
    "opcode",
    "operator",
    "optparse",
    "os",
    "pathlib",
    "pdb",
    "pickle",
    "pickletools",
    "pkgutil",
    "platform",
    "plistlib",
    "poplib",
    "posix",
    "posixpath",
    "pprint",
    "profile",
    "pstats",
    "pty",
    "pwd",
    "py_compile",
    "pyclbr",
    "pydoc",
    "pydoc_data",
    "pyexpat",
    "queue",
    "quopri",
    "random",
    "re",
    "readline",
    "reprlib",
    "resource",
    "rlcompleter",
    "runpy",
    "sched",
    "secrets",
    "select",
    "selectors",
    "shelve",
    "shlex",
    "shutil",
    "signal",
    "site",
    "smtplib",
    "socket",
    "socketserver",
    "sqlite3",
    "sre_compile",
    "sre_constants",
    "sre_parse",
    "ssl",
    "stat",
    "statistics",
    "string",
    "stringprep",
    "struct",
    "subprocess",
    "symtable",
    "sys",
    "sysconfig",
    "syslog",
    "tabnanny",
    "tarfile",
    "tempfile",
    "termios",
    "textwrap",
    "this",
    "threading",
    "time",
    "timeit",
    "tkinter",
    "token",
    "tokenize",
    "tomllib",
    "trace",
    "traceback",
    "tracemalloc",
    "tty",
    "turtle",
    "turtledemo",
    "types",
    "typing",
    "unicodedata",
    "unittest",
    "urllib",
    "uuid",
    "venv",
    "warnings",
    "wave",
    "weakref",
    "webbrowser",
    "winreg",
    "winsound",
    "wsgiref",
    "xml",
    "xmlrpc",
    "zipapp",
    "zipfile",
    "zipimport",
    "zlib",
    "zoneinfo",
];

/// The modules Node has built in that are imported by their bare name:
/// `require('module').builtinModules` of Node 24, by first part. With
/// `node:` before it, any name is Node's.
const NODE_STD: [&str; 56] = [
    "_http_agent",
    "_http_client",
    "_http_common",
    "_http_incoming",
    "_http_outgoing",
    "_http_server",
    "_stream_duplex",
    "_stream_passthrough",
    "_stream_readable",
    "_stream_transform",
    "_stream_wrap",
    "_stream_writable",
    "_tls_common",
    "_tls_wrap",
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "domain",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "repl",
    "stream",
    "string_decoder",
    "sys",
    "timers",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];

/// Where the project's own crates, modules and packages are rooted, from its
/// manifests: what an import that names one of them leads to.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// a Rust crate's name, and the folder its manifest is in
    crates: Vec<(String, String)>,
    /// the folders that hold a crate's manifest
    crate_dirs: BTreeSet<String>,
    /// a Go module's path, and the folder its `go.mod` is in
    go: Vec<(String, String)>,
    /// each `tsconfig.json` and the like, and how it leads paths on
    scripts: Vec<Aliases>,
    /// each `package.json`
    packages: Vec<Package>,
}

#[derive(Debug, Clone, Default)]
struct Aliases {
    dir: String,
    /// where a path that is not relative starts from, when the file says
    base: Option<String>,
    /// a pattern such as `@/*`, and the first place it leads to
    paths: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
struct Package {
    /// the name other packages of the project import it by
    name: Option<String>,
    dir: String,
    main: Option<String>,
    /// the packages it says it depends on: someone else's
    needs: BTreeSet<String>,
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn stem(path: &str) -> &str {
    let name = file_name(path);
    name.split('.').next().unwrap_or(name)
}

/// `rel` as seen from the folder `dir`, with its `.` and `..` worked out.
/// None when it leads above the project.
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn under(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// A `tsconfig.json` as JSON: the file allows comments and a comma before a
/// closing bracket.
fn script_config(text: &str) -> Option<Value> {
    static LAST_COMMA: LazyLock<Regex> = LazyLock::new(|| re(r",(\s*[}\]])"));
    let plain = uncommented(text, &["//"], Some(("/*", "*/")), false);
    let plain = LAST_COMMA.replace_all(&plain, "$1");
    serde_json::from_str::<Value>(&plain).ok()
}

/// What one config says of paths by itself: where paths that are not
/// relative start from, and its aliases, each led to its first place.
fn own_aliases(dir: &str, json: &Value) -> (Option<String>, Option<Vec<(String, String)>>) {
    let options = &json["compilerOptions"];
    let base = options
        .get("baseUrl")
        .and_then(Value::as_str)
        .and_then(|base| join(dir, base));
    let from = base.clone().unwrap_or_else(|| dir.to_string());
    let paths = options
        .get("paths")
        .and_then(Value::as_object)
        .map(|paths| {
            paths
                .iter()
                .filter_map(|(pattern, to)| {
                    let first = to.as_array()?.first()?.as_str()?;
                    Some((pattern.clone(), join(&from, first)?))
                })
                .collect()
        });
    (base, paths)
}

/// The configs one says it `extends`, as paths below the project. One that
/// is a package's, not a file beside it, is someone else's and is left.
fn extended(dir: &str, json: &Value, configs: &BTreeMap<String, Value>) -> Vec<String> {
    let named: Vec<&str> = match &json["extends"] {
        Value::String(one) => vec![one.as_str()],
        Value::Array(several) => several.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    named
        .into_iter()
        .filter(|name| name.starts_with('.'))
        .filter_map(|name| {
            let at = join(dir, name)?;
            [at.clone(), format!("{at}.json")]
                .into_iter()
                .find(|path| configs.contains_key(path))
        })
        .collect()
}

impl Roots {
    /// From the manifests found: each one's path below the project, and its text.
    pub fn of(manifests: &[(String, String)]) -> Roots {
        let mut roots = Roots::default();
        let mut configs: BTreeMap<String, Value> = BTreeMap::new();
        for (path, text) in manifests {
            let dir = folder(path).to_string();
            match file_name(path) {
                "Cargo.toml" => {
                    if let Some(name) = crate_name(text) {
                        roots.crate_dirs.insert(dir.clone());
                        roots.crates.push((name, dir));
                    }
                }
                "go.mod" => {
                    let module = text.lines().find_map(|line| {
                        line.trim()
                            .strip_prefix("module")
                            .map(|rest| rest.trim().trim_matches('"').to_string())
                    });
                    if let Some(module) = module.filter(|module| !module.is_empty()) {
                        roots.go.push((module, dir));
                    }
                }
                "package.json" => {
                    let Ok(json) = serde_json::from_str::<Value>(text) else {
                        continue;
                    };
                    let text_of =
                        |key: &str| json.get(key).and_then(Value::as_str).map(str::to_string);
                    let mut needs: BTreeSet<String> = BTreeSet::new();
                    for kind in [
                        "dependencies",
                        "devDependencies",
                        "peerDependencies",
                        "optionalDependencies",
                    ] {
                        let Some(listed) = json.get(kind).and_then(Value::as_object) else {
                            continue;
                        };
                        for name in listed.keys() {
                            // the types of a package say the package is one
                            // too: `@types/node`, `@types/babel__core`
                            if let Some(typed) = name.strip_prefix("@types/") {
                                needs.insert(match typed.split_once("__") {
                                    Some((scope, name)) => format!("@{scope}/{name}"),
                                    None => typed.to_string(),
                                });
                            }
                            needs.insert(name.clone());
                        }
                    }
                    roots.packages.push(Package {
                        name: text_of("name"),
                        dir,
                        main: text_of("main"),
                        needs,
                    });
                }
                _ => {
                    if let Some(json) = script_config(text) {
                        configs.insert(path.clone(), json);
                    }
                }
            }
        }
        for (path, json) in &configs {
            let dir = folder(path);
            let (mut base, mut paths) = own_aliases(dir, json);
            // what it does not say itself, the config it extends may: a
            // step at a time, each config's paths from where that one is
            let mut seen: BTreeSet<String> = BTreeSet::from([path.clone()]);
            let mut fresh = |named: Vec<String>| -> Vec<String> {
                named
                    .into_iter()
                    .filter(|one| seen.len() <= EXTENDS_MOST && seen.insert(one.clone()))
                    .collect()
            };
            let mut at: Vec<String> = fresh(extended(dir, json, &configs));
            for _ in 0..EXTENDS_STEPS {
                let mut next = Vec::new();
                for parent in &at {
                    let (Some(json), dir) = (configs.get(parent), folder(parent)) else {
                        continue;
                    };
                    let (parent_base, parent_paths) = own_aliases(dir, json);
                    base = base.or(parent_base);
                    paths = paths.or(parent_paths);
                    next.extend(fresh(extended(dir, json, &configs)));
                }
                if next.is_empty() || (base.is_some() && paths.is_some()) {
                    break;
                }
                at = next;
            }
            roots.scripts.push(Aliases {
                dir: dir.to_string(),
                base,
                paths: paths.unwrap_or_default(),
            });
        }
        // the nearest first: the one deepest in the tree is asked first
        roots
            .crates
            .sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.cmp(b)));
        roots
            .go
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.cmp(b)));
        // a stable sort: of a folder's configs, in the order of their names
        roots
            .scripts
            .sort_by_key(|aliases| std::cmp::Reverse(aliases.dir.len()));
        roots
            .packages
            .sort_by(|a, b| (&a.name, &a.dir).cmp(&(&b.name, &b.dir)));
        roots
    }

    /// Whether a folder is where a crate of its own is rooted, apart from
    /// the one its `lib.rs` or `main.rs` makes: `tests`, `examples` and
    /// `benches` beside a crate's manifest, and `src/bin`. With no manifest
    /// read, only at the top of the project: a folder named `tests` deeper
    /// in is a module like any other.
    fn rust_crate_dir(&self, dir: &str) -> bool {
        let above = folder(dir);
        match file_name(dir) {
            "tests" | "examples" | "benches" => self.holds_crate(above),
            "bin" => file_name(above) == "src" && self.holds_crate(folder(above)),
            _ => false,
        }
    }

    /// Whether a crate's manifest is in this folder: one that was read, or
    /// with none read at all, the top of the project.
    fn holds_crate(&self, dir: &str) -> bool {
        self.crate_dirs.contains(dir) || (self.crate_dirs.is_empty() && dir.is_empty())
    }

    /// Whether what a script imports by a name that is not a path, and that
    /// led to no file, is someone else's. One of Node's own modules is,
    /// anything named with a scheme (`node:fs`, `bun:test`), and a package a
    /// `package.json` above the file says it depends on. Of the rest, only
    /// what may be an alias this pass could not lead anywhere is left to
    /// link by spelling: `@/x`, `~/x`, `#x`, and a pattern that a config
    /// above the file names. Any other bare name is a package, listed or
    /// not: with no `package.json` at all, `lodash-es` linked to the one
    /// file of the project that defined a name of its.
    fn script_outside(&self, path: &str, from: &str) -> bool {
        static SCHEME: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z][A-Za-z0-9+.-]*:"));
        if SCHEME.is_match(from) {
            return true;
        }
        let mut parts = from.split('/');
        let first = parts.next().unwrap_or(from);
        if NODE_STD.binary_search(&first).is_ok() {
            return true;
        }
        let package = match (first.starts_with('@'), parts.next()) {
            (true, Some(name)) => format!("{first}/{name}"),
            _ => first.to_string(),
        };
        // a package of the project's own that led to no file here is not
        // someone else's: its names are left to link by spelling
        if self
            .packages
            .iter()
            .any(|known| known.name.as_deref() == Some(package.as_str()))
        {
            return false;
        }
        if self
            .packages
            .iter()
            .any(|known| under(path, &known.dir) && known.needs.contains(&package))
        {
            return true;
        }
        let alias = from.starts_with("@/")
            || from.starts_with("~/")
            || from.starts_with('#')
            || self
                .scripts
                .iter()
                .filter(|aliases| under(path, &aliases.dir))
                .flat_map(|aliases| &aliases.paths)
                .any(|(pattern, _)| match pattern.split_once('*') {
                    Some((before, _)) => from.starts_with(before),
                    None => pattern == from,
                });
        !alias
    }
}

/// The name a crate's library goes by in code: its `[lib]` name, or its
/// package's with every `-` an `_`.
fn crate_name(manifest: &str) -> Option<String> {
    let (mut section, mut package, mut lib) = (String::new(), None, None);
    for line in manifest.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[') {
            section = name.trim_end_matches(']').trim().to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "name" {
            continue;
        }
        let value = value.trim().trim_matches('"').to_string();
        match section.as_str() {
            "package" => package = Some(value),
            "lib" => lib = Some(value),
            _ => {}
        }
    }
    lib.or(package).map(|name| name.replace('-', "_"))
}

/// One file as the links are worked out from it.
pub struct Unit<'a> {
    pub path: &'a str,
    pub lang: Lang,
    pub imports: &'a [Import],
    pub packages: &'a [String],
}

/// Where names are from: files, and whole packages of them. A package is
/// kept as its number, not as its files: a package of thousands of files,
/// each with all the others in reach, is then no more to keep than a small
/// one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    pub files: BTreeSet<usize>,
    /// packages, by their numbers in `Resolved::sets_of`
    pub sets: BTreeSet<usize>,
}

impl Sources {
    pub fn add(&mut self, more: &Sources) {
        self.files.extend(more.files.iter().copied());
        self.sets.extend(more.sets.iter().copied());
    }
}

/// Where a file's imports lead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// the files it imports: each is used, whether or not a name of its
    /// own was matched
    pub direct: BTreeSet<usize>,
    /// what it may use the names of without saying where each is from: its
    /// own package, and what it takes whole (`use a::*`, `#include`)
    pub open: Sources,
    /// where each name an import brings is from. with nothing: from outside
    /// the project, or bound by the file itself
    pub named: HashMap<String, Sources>,
    /// it takes something whole from outside the project: a name with no
    /// import may be from there
    pub wild: bool,
}

/// Where every file's imports lead, in the order of the files.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub reaches: Vec<Reach>,
    /// for each file, the packages it is a file of, by number: its Go
    /// folder, its Java package, its namespace
    pub sets_of: Vec<Vec<usize>>,
}

/// The files of the map, by the ways an import asks for one.
struct Index<'a> {
    units: &'a [Unit<'a>],
    at: HashMap<&'a str, usize>,
    by_name: HashMap<&'a str, Vec<usize>>,
    /// the number of each package: of a family of languages, a folder (0)
    /// or a package's name (1)
    sets: HashMap<(u8, u8, &'a str), usize>,
    sets_of: Vec<Vec<usize>>,
    /// the files of a package that are named so, without their ending: the
    /// class `a.b.C` is `C.java` of the package `a.b`
    classes: HashMap<(u8, &'a str, &'a str), Vec<usize>>,
    /// the folders that hold Go files, by the last part of their paths
    go_dirs: HashMap<&'a str, Vec<&'a str>>,
    /// Python's packages, by the name of the folder each `__init__.py` is in
    inits: HashMap<&'a str, Vec<usize>>,
    /// the names of the folders that hold Python files
    python_dirs: HashSet<&'a str>,
}

const DIR: u8 = 0;
const PACKAGE: u8 = 1;

impl<'a> Index<'a> {
    fn new(units: &'a [Unit<'a>]) -> Self {
        let mut index = Index {
            units,
            at: HashMap::new(),
            by_name: HashMap::new(),
            sets: HashMap::new(),
            sets_of: vec![Vec::new(); units.len()],
            classes: HashMap::new(),
            go_dirs: HashMap::new(),
            inits: HashMap::new(),
            python_dirs: HashSet::new(),
        };
        // the folders already listed: asked of the list itself, ten thousand
        // folders of one name were gone through for every file
        let mut go_seen: HashSet<&'a str> = HashSet::new();
        for (i, unit) in units.iter().enumerate() {
            let (dir, family) = (folder(unit.path), unit.lang.family());
            index.at.insert(unit.path, i);
            index
                .by_name
                .entry(file_name(unit.path))
                .or_default()
                .push(i);
            let mut number = |key: (u8, u8, &'a str)| {
                let next = index.sets.len();
                let set = *index.sets.entry(key).or_insert(next);
                index.sets_of[i].push(set);
            };
            // the languages whose files see each other with no import
            if matches!(unit.lang, Lang::Go | Lang::Java) {
                number((family, DIR, dir));
            }
            for package in unit.packages {
                number((family, PACKAGE, package.as_str()));
                index
                    .classes
                    .entry((family, package.as_str(), stem(unit.path)))
                    .or_default()
                    .push(i);
            }
            index.sets_of[i].sort_unstable();
            index.sets_of[i].dedup();
            match unit.lang {
                Lang::Go => {
                    if go_seen.insert(dir) {
                        index.go_dirs.entry(file_name(dir)).or_default().push(dir);
                    }
                }
                Lang::Python => {
                    index.python_dirs.insert(file_name(dir));
                    if file_name(unit.path) == "__init__.py" {
                        index.inits.entry(file_name(dir)).or_default().push(i);
                    }
                }
                _ => {}
            }
        }
        index
    }

    fn file(&self, path: &str) -> Option<usize> {
        self.at.get(path).copied()
    }

    /// The first of `base` with each of these endings that is a file.
    fn with(&self, base: &str, endings: &[&str]) -> Option<usize> {
        endings
            .iter()
            .find_map(|ending| self.file(&format!("{base}{ending}")))
    }

    /// The package of a family's files in a folder, or with a name, where
    /// any file is of it.
    fn set(&self, lang: Lang, kind: u8, name: &str) -> Option<usize> {
        self.sets.get(&(lang.family(), kind, name)).copied()
    }

    /// The files of the package or namespace `package` that are named `class`.
    fn class(&self, lang: Lang, package: &str, class: &str) -> Vec<usize> {
        self.classes
            .get(&(lang.family(), package, class))
            .cloned()
            .unwrap_or_default()
    }

    /// The files whose path ends with `tail`, a whole name at a time. Of
    /// several, those that share most of their folders with `near`.
    fn ending(&self, tail: &str, near: &str) -> Vec<usize> {
        let tail = tail.trim_start_matches("./");
        let Some(named) = self.by_name.get(file_name(tail)) else {
            return Vec::new();
        };
        self.nearest(self.ended(named, tail), near)
    }

    fn ended(&self, among: &[usize], tail: &str) -> Vec<usize> {
        among
            .iter()
            .copied()
            .filter(|&i| {
                let path = self.units[i].path;
                path == tail
                    || path
                        .strip_suffix(tail)
                        .is_some_and(|before| before.ends_with('/'))
            })
            .collect()
    }

    fn nearest(&self, found: Vec<usize>, near: &str) -> Vec<usize> {
        if found.len() < 2 {
            return found;
        }
        let shared = |i: usize| {
            folder(self.units[i].path)
                .split('/')
                .zip(near.split('/'))
                .take_while(|(a, b)| a == b)
                .count()
        };
        let most = found.iter().map(|&i| shared(i)).max().unwrap_or(0);
        found.into_iter().filter(|&i| shared(i) == most).collect()
    }
}

/// What one import led to.
#[derive(Default)]
struct Led {
    direct: Vec<usize>,
    /// in reach, though not imported as files: a header's own source
    scope: Vec<usize>,
    /// packages in reach, by number
    sets: Vec<usize>,
}

impl Led {
    fn file(i: Option<usize>) -> Led {
        Led::files(i.into_iter().collect())
    }

    fn files(direct: Vec<usize>) -> Led {
        Led {
            direct,
            ..Led::default()
        }
    }

    fn set(set: Option<usize>) -> Led {
        Led {
            sets: set.into_iter().collect(),
            ..Led::default()
        }
    }

    fn is_empty(&self) -> bool {
        self.direct.is_empty() && self.scope.is_empty() && self.sets.is_empty()
    }
}

/// Where every file's imports lead, in the order of `units`.
pub fn resolve(units: &[Unit], roots: &Roots) -> Resolved {
    let index = Index::new(units);
    let mut out: Vec<Reach> = Vec::with_capacity(units.len());
    for (i, unit) in units.iter().enumerate() {
        let mut reach = Reach::default();
        if unit.lang == Lang::Rust {
            rust_reach(&index, roots, unit, &mut reach);
        }
        let script = matches!(unit.lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx);
        for import in unit.imports {
            // led above, in an order of its own
            if unit.lang == Lang::Rust {
                break;
            }
            if import.from == LOCAL {
                reach.bind(&import.names, &Sources::default());
                continue;
            }
            if import.from == EXPORTS {
                continue;
            }
            let led = match unit.lang {
                Lang::Rust => Led::default(),
                Lang::Python => python_led(&index, unit.path, import),
                Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
                    Led::file(script_led(&index, roots, unit.path, &import.from))
                }
                Lang::Go => go_led(&index, roots, unit.path, &import.from),
                Lang::Java => java_led(&index, unit.lang, &import.from),
                Lang::C | Lang::Cpp => include_led(&index, unit.path, &import.from),
                Lang::CSharp => {
                    Led::set(index.set(unit.lang, PACKAGE, import.from.trim_matches('.')))
                }
                Lang::Ruby => ruby_led(&index, unit.path, &import.from),
                Lang::Php => php_led(&index, unit, &import.from),
            };
            // with no name said, all that is in it is taken. a script says
            // so itself, and may import a file for what it does alone
            let whole = import.whole || (import.names.is_empty() && !script);
            if led.is_empty() {
                // a name brought from a place that is not in the project.
                // where a script's import may be led by rules this pass
                // does not know, its names are left to link by spelling
                let outside = match unit.lang {
                    _ if script => {
                        import.from.starts_with(['.', '/'])
                            || roots.script_outside(unit.path, &import.from)
                    }
                    lang => names_outside(lang, &import.from),
                };
                if outside {
                    reach.bind(&import.names, &Sources::default());
                }
                reach.wild |= whole && unit.lang == Lang::Python;
                continue;
            }
            reach.direct.extend(led.direct.iter().copied());
            let from = Sources {
                files: led.direct.into_iter().chain(led.scope).collect(),
                sets: led.sets.into_iter().collect(),
            };
            reach.bind(&import.names, &from);
            if whole {
                reach.open.add(&from);
            }
        }
        // what the language puts in reach with no import at all
        let own_dir = index.set(unit.lang, DIR, folder(unit.path));
        match unit.lang {
            Lang::Go => reach.open.sets.extend(own_dir),
            Lang::Java => {
                if unit.packages.is_empty() {
                    reach.open.sets.extend(own_dir);
                }
                for package in unit.packages {
                    reach
                        .open
                        .sets
                        .extend(index.set(unit.lang, PACKAGE, package));
                }
            }
            Lang::CSharp | Lang::Php => {
                let between = if unit.lang == Lang::Php { '\\' } else { '.' };
                for package in unit.packages {
                    reach
                        .open
                        .sets
                        .extend(index.set(unit.lang, PACKAGE, package));
                    // code in `A.B.C` sees `A.B` and `A` too
                    if unit.lang == Lang::CSharp {
                        let mut outer = package.as_str();
                        while let Some((parent, _)) = outer.rsplit_once(between) {
                            reach
                                .open
                                .sets
                                .extend(index.set(unit.lang, PACKAGE, parent));
                            outer = parent;
                        }
                    }
                }
            }
            _ => {}
        }
        reach.direct.remove(&i);
        reach.open.files.remove(&i);
        for from in reach.named.values_mut() {
            from.files.remove(&i);
        }
        out.push(reach);
    }
    Resolved {
        reaches: out,
        sets_of: index.sets_of,
    }
}

impl Reach {
    /// Says where names are from: `from`, or with nothing in it, nowhere
    /// in the project.
    fn bind(&mut self, names: &[String], from: &Sources) {
        for name in names {
            self.named.entry(name.clone()).or_default().add(from);
        }
    }
}

/// Whether the names of an import that led nowhere are from outside the
/// project. Where a path may be led by rules this pass does not know, a name
/// is left to link by its spelling.
fn names_outside(lang: Lang, from: &str) -> bool {
    match lang {
        // a name with no namespace is looked for in the file's own
        Lang::Php => from.contains('\\'),
        Lang::C | Lang::Cpp | Lang::CSharp | Lang::Ruby => false,
        _ => true,
    }
}

/// Where a Rust file's own children are, and where its `super` is: the
/// folder its module's files are in, and the folder of the module above.
fn rust_dirs(roots: &Roots, path: &str) -> (String, Option<String>) {
    let dir = folder(path);
    // a file that is a crate's root, or a folder's `mod.rs`, has its
    // children beside it
    let root = matches!(stem(path), "mod" | "lib" | "main")
        || roots.rust_crate_dir(dir)
        || (file_name(path) == "build.rs" && roots.holds_crate(dir));
    if root {
        let above = (stem(path) == "mod").then(|| folder(dir).to_string());
        (dir.to_string(), above)
    } else {
        let own = if dir.is_empty() {
            stem(path).to_string()
        } else {
            format!("{dir}/{}", stem(path))
        };
        (own, Some(dir.to_string()))
    }
}

/// The file a Rust path leads to: the longest run of its parts, from the
/// folder `from`, that is a module's file. With none of its parts a module,
/// the file of `from` itself.
fn rust_module(index: &Index, from: &str, parts: &[&str]) -> Option<usize> {
    for most in (1..=parts.len()).rev() {
        let Some(base) = join(from, &parts[..most].join("/")) else {
            continue;
        };
        if let Some(found) = index.with(&base, &[".rs", "/mod.rs"]) {
            return Some(found);
        }
    }
    // the folder's own file: a crate's root, a `mod.rs`, or the file the
    // folder is named after
    ["lib.rs", "main.rs", "mod.rs"]
        .iter()
        .find_map(|name| index.file(&join(from, name)?))
        .or_else(|| {
            index
                .file(&format!("{from}.rs"))
                .filter(|_| !from.is_empty())
        })
}

/// The folder a Rust file's crate is rooted in: the nearest one above it
/// that holds a `lib.rs` or a `main.rs`, or is a crate's `tests` and the
/// like. A file outside any is a crate of its own, as a test is.
fn rust_root(index: &Index, roots: &Roots, path: &str) -> String {
    let mut dir = folder(path);
    loop {
        let rooted = roots.rust_crate_dir(dir)
            || ["lib.rs", "main.rs"]
                .iter()
                .any(|name| join(dir, name).is_some_and(|at| index.file(&at).is_some()));
        if rooted {
            return dir.to_string();
        }
        if dir.is_empty() {
            return folder(path).to_string();
        }
        dir = folder(dir);
    }
}

fn rust_led(index: &Index, roots: &Roots, path: &str, from: &str) -> Led {
    let (own, above) = rust_dirs(roots, path);
    let parts: Vec<&str> = from.split("::").collect();
    let found = match parts[0] {
        "crate" => rust_module(index, &rust_root(index, roots, path), &parts[1..]),
        "self" => rust_module(index, &own, &parts[1..]),
        "super" => {
            let mut from = above;
            let mut rest = &parts[1..];
            while rest.first() == Some(&"super") {
                from = from.map(|dir| folder(&dir).to_string());
                rest = &rest[1..];
            }
            from.and_then(|dir| rust_module(index, &dir, rest))
        }
        first => {
            if let Some((_, dir)) = roots.crates.iter().find(|(name, _)| name == first) {
                let src = join(dir, "src").unwrap_or_default();
                rust_module(index, &src, &parts[1..])
            } else {
                // a child module named without `self`. any other name is a
                // crate, and one no manifest of the project names is someone
                // else's: `use http::StatusCode` is not the project's own
                // `http.rs`, wherever that is
                join(&own, first)
                    .and_then(|base| index.with(&base, &[".rs", "/mod.rs"]))
                    .and_then(|_| rust_module(index, &own, &parts))
            }
        }
    };
    Led::file(found)
}

/// Where a Rust file's imports lead. Its `use`s are led first: a path
/// written out where it is used, as `fs::read(..)`, often starts with a name
/// one of them brought, and is then from where that one is from.
fn rust_reach(index: &Index, roots: &Roots, unit: &Unit, reach: &mut Reach) {
    let written_out = |import: &&Import| import.names.is_empty() && !import.whole;
    let of = |files: &[usize]| Sources {
        files: files.iter().copied().collect(),
        sets: BTreeSet::new(),
    };
    // the names the `use`s bring. a `let` binds a value: it is no start of
    // a path, though it may be spelled as a crate is
    let mut brought: HashMap<&str, Vec<usize>> = HashMap::new();
    for import in unit.imports.iter().filter(|import| !written_out(import)) {
        if import.from == LOCAL {
            reach.bind(&import.names, &Sources::default());
            continue;
        }
        let files = rust_led(index, roots, unit.path, &import.from).direct;
        for name in &import.names {
            brought
                .entry(name.as_str())
                .or_default()
                .extend(files.iter().copied());
        }
        reach.direct.extend(files.iter().copied());
        reach.bind(&import.names, &of(&files));
        if import.whole {
            reach.wild |= files.is_empty();
            reach.open.files.extend(files);
        }
    }
    for import in unit.imports.iter().filter(written_out) {
        let parts: Vec<String> = import
            .from
            .split("::")
            .filter(|part| !matches!(*part, "crate" | "self" | "super"))
            .map(str::to_string)
            .collect();
        let first = import.from.split("::").next().unwrap_or_default();
        let files: Vec<usize> = match brought.get(first) {
            // led on by a `use`: `fs::read` after `use std::fs`
            Some(files) => files.clone(),
            None => {
                let files = rust_led(index, roots, unit.path, &import.from).direct;
                reach.direct.extend(files.iter().copied());
                files
            }
        };
        // every part of the path is said where it is from by the path
        // itself: `mcp` in `mcp::headers_for(..)` is that module
        reach.bind(&parts, &of(&files));
    }
}

const PY: [&str; 3] = [".py", "/__init__.py", ".pyi"];

/// The file of a Python module where Python would find it from a file: from
/// the file's own folder upward to the top of the project, and in a `src`
/// beside each of those.
fn python_near(index: &Index, path: &str, dotted: &str) -> Option<usize> {
    let rel = dotted.replace('.', "/");
    let mut dir = Some(folder(path));
    while let Some(at) = dir {
        let found = [join(at, &rel), join(at, &format!("src/{rel}"))]
            .into_iter()
            .flatten()
            .find_map(|base| index.with(&base, &PY));
        if found.is_some() {
            return found;
        }
        dir = (!at.is_empty()).then(|| folder(at));
    }
    None
}

/// The file of a Python module named from the top. It is looked for where
/// Python would find it: from the file's own folder upward to the top of
/// the project, and in a `src` beside each of those. A path of two parts
/// or more says enough to be looked for anywhere else too, where one file
/// alone ends with it; a single name does not, and is then someone else's.
fn python_module(index: &Index, path: &str, dotted: &str) -> Option<usize> {
    if let Some(found) = python_near(index, path, dotted) {
        return Some(found);
    }
    if !dotted.contains('.') {
        return None;
    }
    let rel = dotted.replace('.', "/");
    let near = folder(path);
    let module = index.ending(&format!("{rel}.py"), near);
    if let [one] = module.as_slice() {
        return Some(*one);
    }
    // a package: asked of the packages whose folder is named as its last
    // part is, not of every `__init__.py` there is
    let packages = index.inits.get(file_name(&rel))?;
    let found = index.nearest(index.ended(packages, &format!("{rel}/__init__.py")), near);
    match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

fn python_led(index: &Index, path: &str, import: &Import) -> Led {
    let from = import.from.as_str();
    let dots = from.chars().take_while(|c| *c == '.').count();
    let rest = &from[dots..];
    // Python's own library is no file of the project, unless the project
    // has the very module asked for under that name where Python looks
    // first: from the file's folder upward, and in a `src` beside each of
    // those. `from profile.models import Profile` with a `profile/models.py`
    // there is the project's. it is not looked for anywhere else, as a
    // module of another name is. the bare name stays Python's: `import
    // logging` inside a package does not mean the `logging.py` beside the
    // file
    let first = rest.split('.').next().unwrap_or(rest);
    if dots == 0 && PYTHON_STD.binary_search(&first).is_ok() {
        let mut found: Vec<usize> = Vec::new();
        if rest.contains('.') {
            found.extend(python_near(index, path, rest));
        }
        if found.is_empty() {
            // `from profile import models`: a module of it taken by name
            found.extend(
                import
                    .names
                    .iter()
                    .filter(|name| name.as_str() != first)
                    .filter_map(|name| python_near(index, path, &format!("{rest}.{name}"))),
            );
        }
        return Led::files(found);
    }
    let module = |dotted: &str| -> Option<usize> {
        if dots == 0 {
            return python_module(index, path, dotted);
        }
        // one dot is the file's own package, each more a folder up
        let mut dir = folder(path).to_string();
        for _ in 1..dots {
            dir = folder(&dir).to_string();
        }
        let base = join(&dir, &dotted.replace('.', "/"))?;
        if dotted.is_empty() {
            return index.file(&format!("{base}/__init__.py"));
        }
        index.with(&base, &PY)
    };
    let whole = module(rest);
    let mut found: Vec<usize> = Vec::new();
    // `from a import b`: `b` may be a module of the package `a`. of a
    // module that is a file of its own, it is a name in that file; and
    // where no folder of the project is named `a`, there is no such package
    let package = match whole {
        Some(file) => file_name(index.units[file].path) == "__init__.py",
        None => {
            dots > 0
                || index
                    .python_dirs
                    .contains(rest.rsplit('.').next().unwrap_or(rest))
        }
    };
    if package {
        for name in &import.names {
            let dotted = if rest.is_empty() {
                name.clone()
            } else {
                format!("{rest}.{name}")
            };
            found.extend(module(&dotted));
        }
    }
    match whole {
        Some(whole) => found.push(whole),
        // `import a.b.c` with only `a/b.py` in the project
        None if found.is_empty() && dots == 0 => {
            let mut dotted = rest;
            while let Some((outer, _)) = dotted.rsplit_once('.') {
                if let Some(file) = python_module(index, path, outer) {
                    found.push(file);
                    break;
                }
                dotted = outer;
            }
        }
        None => {}
    }
    Led::files(found)
}

const SCRIPT: [&str; 10] = [
    ".ts", ".tsx", ".d.ts", ".js", ".jsx", ".mjs", ".cjs", ".mts", ".cts", ".json",
];

/// The file a path of a script leads to: itself, itself with an ending, or
/// the index of the folder it names.
fn script_file(index: &Index, base: &str) -> Option<usize> {
    if let Some(found) = index.file(base) {
        return Some(found);
    }
    // `./x.js` written for what is `x.ts` before it is built
    let bare = [".js", ".jsx", ".mjs", ".cjs"]
        .iter()
        .find_map(|ending| base.strip_suffix(ending))
        .unwrap_or(base);
    index.with(bare, &SCRIPT).or_else(|| {
        let folder = format!("{base}/index");
        index.with(&folder, &SCRIPT)
    })
}

fn script_led(index: &Index, roots: &Roots, path: &str, from: &str) -> Option<usize> {
    if from.starts_with('.') {
        return script_file(index, &join(folder(path), from)?);
    }
    // each `tsconfig.json` and the like above the file, the nearest first
    for aliases in roots.scripts.iter().filter(|a| under(path, &a.dir)) {
        for (pattern, to) in &aliases.paths {
            let led = match pattern.split_once('*') {
                Some((before, after)) => from
                    .strip_prefix(before)
                    .and_then(|rest| rest.strip_suffix(after))
                    .map(|middle| to.replacen('*', middle, 1)),
                None => (pattern == from).then(|| to.clone()),
            };
            if let Some(found) = led.and_then(|base| script_file(index, &base)) {
                return Some(found);
            }
        }
        if let Some(found) = aliases
            .base
            .as_ref()
            .and_then(|base| join(base, from))
            .and_then(|base| script_file(index, &base))
        {
            return Some(found);
        }
    }
    // a package of the project's own, by the name its `package.json` gives it
    for package in &roots.packages {
        let (Some(name), dir) = (&package.name, &package.dir) else {
            continue;
        };
        let Some(rest) = from.strip_prefix(name.as_str()) else {
            continue;
        };
        if rest.is_empty() {
            let entry = package
                .main
                .as_ref()
                .and_then(|main| join(dir, main))
                .and_then(|base| script_file(index, &base));
            let found = entry
                .or_else(|| script_file(index, &join(dir, "src/index")?))
                .or_else(|| script_file(index, &join(dir, "index")?));
            if found.is_some() {
                return found;
            }
        } else if let Some(rest) = rest.strip_prefix('/') {
            let found = script_file(index, &join(dir, rest)?)
                .or_else(|| script_file(index, &join(dir, &format!("src/{rest}"))?));
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn go_led(index: &Index, roots: &Roots, path: &str, from: &str) -> Led {
    // a module of the project's own: the folder below its `go.mod` that the
    // rest of the path names
    for (module, dir) in &roots.go {
        let Some(rest) = from.strip_prefix(module.as_str()) else {
            continue;
        };
        if !(rest.is_empty() || rest.starts_with('/')) {
            continue;
        }
        if let Some(package) = join(dir, rest) {
            return Led::set(index.set(Lang::Go, DIR, &package));
        }
    }
    // a file a `go.mod` governs imports the project's own by its module's
    // path alone. anything else is Go's library or someone else's module,
    // whatever folder of the project is named as its last part is
    if roots.go.iter().any(|(_, dir)| under(path, dir)) {
        return Led::default();
    }
    // with no `go.mod` above the file: the folder the path's last parts
    // name, asked of the folders whose own last part is the path's
    let parts: Vec<&str> = from.split('/').collect();
    let named = parts.last().and_then(|last| index.go_dirs.get(last));
    let Some(named) = named.filter(|_| parts.len() >= 2) else {
        // a single name is Go's own library
        return Led::default();
    };
    for from_part in 0..parts.len() - 1 {
        let tail = parts[from_part..].join("/");
        let mut dirs: Vec<&str> = named
            .iter()
            .copied()
            .filter(|dir| {
                *dir == tail
                    || dir
                        .strip_suffix(tail.as_str())
                        .is_some_and(|before| before.ends_with('/'))
            })
            .collect();
        if !dirs.is_empty() {
            dirs.sort_unstable();
            return Led {
                sets: dirs
                    .into_iter()
                    .filter_map(|dir| index.set(Lang::Go, DIR, dir))
                    .collect(),
                ..Led::default()
            };
        }
    }
    Led::default()
}

fn java_led(index: &Index, lang: Lang, from: &str) -> Led {
    if let Some(package) = from.strip_suffix(".*") {
        return Led::set(index.set(lang, PACKAGE, package.trim_matches('.')));
    }
    // `a.b.C`, or `a.b.C.member` of a static import: the class is the part
    // whose package some file says it is in
    let mut rest = from;
    while let Some((package, class)) = rest.rsplit_once('.') {
        let found = index.class(lang, package, class);
        if !found.is_empty() {
            return Led::files(found);
        }
        rest = package;
    }
    // no file says its package: by the folders the name spells out
    let tail = format!("{}.java", from.replace('.', "/"));
    Led::files(index.ending(&tail, ""))
}

fn include_led(index: &Index, path: &str, from: &str) -> Led {
    let (name, quoted) = match from.strip_prefix('<') {
        Some(name) => (name.trim_end_matches('>'), false),
        None => (from, true),
    };
    let beside = quoted
        .then(|| join(folder(path), name))
        .flatten()
        .and_then(|at| index.file(&at));
    let found: Vec<usize> = match beside {
        Some(found) => vec![found],
        None => {
            let found = index.ending(name, folder(path));
            // between angle brackets it may be the system's: one file or none
            if !quoted && found.len() != 1 {
                Vec::new()
            } else {
                found
            }
        }
    };
    // what a header declares, the file of the same name defines: the one
    // beside it, or with none there, the only one in the project
    let mut led = Led::files(found);
    for &header in &led.direct {
        let of = index.units[header].path;
        let named: Vec<usize> = ["c", "cc", "cpp", "cxx"]
            .iter()
            .filter_map(|ending| index.by_name.get(format!("{}.{ending}", stem(of)).as_str()))
            .flatten()
            .copied()
            .collect();
        let beside: Vec<usize> = named
            .iter()
            .copied()
            .filter(|&j| folder(index.units[j].path) == folder(of))
            .collect();
        match (beside.is_empty(), named.as_slice()) {
            (false, _) => led.scope.extend(beside),
            (true, [one]) => led.scope.push(*one),
            _ => {}
        }
    }
    led
}

/// The folders Ruby looks in for what a `require` names: `lib`, `spec` and
/// `test` beside each folder above the file, those folders themselves where
/// the file is in one, and the top of the project.
fn ruby_roots(path: &str) -> Vec<String> {
    let mut roots = Vec::new();
    let mut dir = Some(folder(path));
    while let Some(at) = dir {
        if matches!(file_name(at), "lib" | "spec" | "test") {
            roots.push(at.to_string());
        }
        for load in ["lib", "spec", "test"] {
            roots.extend(join(at, load));
        }
        dir = (!at.is_empty()).then(|| folder(at));
    }
    roots.push(String::new());
    roots
}

fn ruby_led(index: &Index, path: &str, from: &str) -> Led {
    if let Some(name) = from.strip_prefix("lib:") {
        // by that path under a folder Ruby loads from, and no other way: a
        // file that only ends as the name does is not what `require "logger"`
        // asks for
        let found = ruby_roots(path)
            .iter()
            .filter_map(|root| join(root, name))
            .find_map(|base| index.with(&base, &["", ".rb"]));
        return Led::file(found);
    }
    let base = join(folder(path), from);
    Led::file(base.and_then(|base| index.with(&base, &["", ".rb"])))
}

fn php_led(index: &Index, unit: &Unit, from: &str) -> Led {
    if let Some(file) = from.strip_prefix("file:") {
        let beside =
            join(folder(unit.path), file.trim_start_matches('/')).and_then(|at| index.file(&at));
        return match beside {
            Some(found) => Led::file(Some(found)),
            None => match index
                .ending(file.trim_start_matches('/'), folder(unit.path))
                .as_slice()
            {
                [one] => Led::file(Some(*one)),
                _ => Led::default(),
            },
        };
    }
    let (space, class) = match from.rsplit_once('\\') {
        Some((space, class)) => (space.to_string(), class),
        // a bare name is of the file's own namespace
        None => (unit.packages.first().cloned().unwrap_or_default(), from),
    };
    let named = index.class(unit.lang, space.trim_matches('\\'), class);
    if !named.is_empty() {
        return Led::files(named);
    }
    // `use App\Models;` names a namespace: its files are in reach
    let whole = index.set(unit.lang, PACKAGE, from.trim_matches('\\'));
    if whole.is_some() {
        return Led::set(whole);
    }
    // no file says its namespace: by the folders the name spells out
    let tail = format!("{}.php", from.replace('\\', "/"));
    match index.ending(&tail, "").as_slice() {
        [one] => Led::file(Some(*one)),
        _ => Led::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_use_tree_of_a_hundred_thousand_braces_is_read_and_returns() {
        let deep = format!("use {}{};\n", "{".repeat(100_000), "}".repeat(100_000));
        assert!(read(Lang::Rust, &deep).imports.is_empty());
        // and one never closed
        let open = format!("use a::{};\n", "{b::".repeat(100_000));
        assert!(read(Lang::Rust, &open).imports.is_empty());
    }

    #[test]
    fn a_python_file_of_lists_never_closed_is_read_once_and_not_once_a_list() {
        // each of these lines was read to the end of the file for its `)`:
        // sixteen seconds for this one file, where it is now a moment
        let began = std::time::Instant::now();
        let open = "from a import (\n".repeat(32_000);
        let read_open = read(Lang::Python, &open);
        assert_eq!(read_open.imports.len(), 1);
        assert_eq!(
            (
                read_open.imports[0].from.as_str(),
                read_open.imports[0].names.len()
            ),
            ("a", 0)
        );
        // and closed far below, past where a list is looked for its end
        let far = format!("from a import (\n{}b)\n", "    c,\n".repeat(4_000));
        assert!(read(Lang::Python, &far).imports[0].names.is_empty());
        assert!(
            began.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
    }

    #[test]
    fn a_mark_looked_for_ahead_is_kept_until_it_is_passed() {
        // the time the test above allows would not tell a mark looked for
        // again at every asking from one that is kept: this does
        let text = "a(b)c(d";
        let mut ahead = Ahead::new(')');
        assert_eq!(ahead.at(text, 0), Some(3));
        assert_eq!(ahead.kept, Some((0, Some(3))));
        // asked from further on, before what was found: it is not looked for again
        assert_eq!(ahead.at(text, 2), Some(3));
        assert_eq!(ahead.kept, Some((0, Some(3))));
        // past it, it is, and that there is none is kept too
        assert_eq!(ahead.at(text, 4), None);
        assert_eq!(ahead.kept, Some((4, None)));
        assert_eq!(ahead.at(text, 6), None);
        assert_eq!(ahead.kept, Some((4, None)));
    }

    #[test]
    fn a_place_knows_how_many_modules_written_out_in_the_file_it_is_inside_of() {
        let text = "mod a { fn x() {} mod b { } } fn y() { } mod c {";
        let changes = inline_modules(text);
        let depth = |at: usize| match changes.partition_point(|(from, _)| *from < at) {
            0 => 0,
            after => changes[after - 1].1,
        };
        let at = |word: &str| text.find(word).unwrap();
        assert_eq!(
            [
                depth(0),
                depth(at("fn x")),
                depth(at("mod b") + 8),
                depth(at("fn y")),
                depth(text.len())
            ],
            [0, 1, 2, 0, 1]
        );
        // a `use` of the file's own module, seen from inside a module written out in it, is no import
        let read = read(
            Lang::Rust,
            "use crate::a::x;\nmod tests {\n    use super::*;\n    use super::super::b::y;\n}\n",
        );
        let from: Vec<&str> = read
            .imports
            .iter()
            .map(|import| import.from.as_str())
            .collect();
        assert_eq!(from, ["crate::a::x", "super::b::y"]);
    }
}
