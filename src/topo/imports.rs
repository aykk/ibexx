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

use super::Lang;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
/// `let pick = ..` makes `pick(..)` a call of the file's own.
pub const LOCAL: &str = "=";
/// Where the names a JavaScript or TypeScript module exports are kept. A
/// file that has it is a module: what it does not export, no other file
/// can use.
pub const EXPORTS: &str = "export";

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
    let depth = |at: usize| {
        inline
            .iter()
            .filter(|(start, end)| *start < at && at < *end)
            .count()
    };
    for found in USE.captures_iter(text) {
        let at = found.get(0).map_or(0, |all| all.start());
        rust_tree(&found[1], "", depth(at), out);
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

/// Where the modules written out in the file itself are: `mod tests { .. }`,
/// from its brace to the one that closes it.
fn inline_modules(text: &str) -> Vec<(usize, usize)> {
    static INLINE: LazyLock<Regex> = LazyLock::new(|| re(r"\bmod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{"));
    INLINE
        .find_iter(text)
        .map(|found| {
            let start = found.end() - 1;
            let mut open = 0usize;
            let end = text[start..].bytes().position(|b| {
                match b {
                    b'{' => open += 1,
                    b'}' => open = open.saturating_sub(1),
                    _ => return false,
                }
                open == 0
            });
            (start, end.map_or(text.len(), |end| start + end))
        })
        .collect()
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
fn rust_tree(tree: &str, prefix: &str, depth: usize, out: &mut Gathered) {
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
                    rust_tree(&inner[from..at], &prefix, depth, out);
                    from = at + 1;
                }
                _ => {}
            }
        }
        rust_tree(&inner[from..], &prefix, depth, out);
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
    static FROM: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?m)^[ \t]*from[ \t]+(\.*[A-Za-z_][\w.]*|\.+)[ \t]+import[ \t]+(\([^)]*\)|[^\n\\]*(?:\\\r?\n[^\n\\]*)*)",
        )
    });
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
    for found in FROM.captures_iter(text) {
        let names = found[2]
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

/// The files named beside the source that say where a project's own parts
/// are rooted. Read on the map's walk.
pub const MANIFESTS: [&str; 5] = [
    "Cargo.toml",
    "go.mod",
    "tsconfig.json",
    "jsconfig.json",
    "package.json",
];

/// Where the project's own crates, modules and packages are rooted, from its
/// manifests: what an import that names one of them leads to.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// a Rust crate's name, and the folder its manifest is in
    crates: Vec<(String, String)>,
    /// a Go module's path, and the folder its `go.mod` is in
    go: Vec<(String, String)>,
    /// a folder with a `tsconfig.json`, and how it leads paths on
    scripts: Vec<Aliases>,
    /// a JavaScript package's name, its folder and its `main`
    packages: Vec<(String, String, Option<String>)>,
}

#[derive(Debug, Clone, Default)]
struct Aliases {
    dir: String,
    /// where a path that is not relative starts from, when the file says
    base: Option<String>,
    /// a pattern such as `@/*`, and the first place it leads to
    paths: Vec<(String, String)>,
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

impl Roots {
    /// From the manifests found: each one's path below the project, and its text.
    pub fn of(manifests: &[(String, String)]) -> Roots {
        let mut roots = Roots::default();
        for (path, text) in manifests {
            let dir = folder(path).to_string();
            match file_name(path) {
                "Cargo.toml" => {
                    if let Some(name) = crate_name(text) {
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
                    let main = json.get("main").and_then(Value::as_str).map(str::to_string);
                    if let Some(name) = json.get("name").and_then(Value::as_str) {
                        roots.packages.push((name.to_string(), dir, main));
                    }
                }
                _ => {
                    // the file allows comments and a comma before a closing bracket
                    static LAST_COMMA: LazyLock<Regex> = LazyLock::new(|| re(r",(\s*[}\]])"));
                    let plain = uncommented(text, &["//"], Some(("/*", "*/")), false);
                    let plain = LAST_COMMA.replace_all(&plain, "$1");
                    let Ok(json) = serde_json::from_str::<Value>(&plain) else {
                        continue;
                    };
                    let options = &json["compilerOptions"];
                    let base = options
                        .get("baseUrl")
                        .and_then(Value::as_str)
                        .and_then(|base| join(&dir, base));
                    let from = base.clone().unwrap_or_else(|| dir.clone());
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
                        })
                        .unwrap_or_default();
                    roots.scripts.push(Aliases { dir, base, paths });
                }
            }
        }
        // the nearest first: the one deepest in the tree is asked first
        roots
            .crates
            .sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.cmp(b)));
        roots
            .go
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.cmp(b)));
        roots
            .scripts
            .sort_by(|a, b| b.dir.len().cmp(&a.dir.len()).then(a.dir.cmp(&b.dir)));
        roots.packages.sort();
        roots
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

/// Where a file's imports lead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// the files it imports: each is used, whether or not a name of its
    /// own was matched
    pub direct: BTreeSet<usize>,
    /// the files whose names it may use without saying where each is from:
    /// those of its package, and what it takes whole (`use a::*`, `#include`)
    pub open: BTreeSet<usize>,
    /// where each name an import brings is from. with no file: from outside
    /// the project, or bound by the file itself
    pub named: HashMap<String, BTreeSet<usize>>,
    /// it takes something whole from outside the project: a name with no
    /// import may be from there
    pub wild: bool,
}

/// The files of the map, by the ways an import asks for one.
struct Index<'a> {
    units: &'a [Unit<'a>],
    at: HashMap<&'a str, usize>,
    /// the files right in a folder
    in_dir: HashMap<&'a str, Vec<usize>>,
    by_name: HashMap<&'a str, Vec<usize>>,
    /// the files that say they are part of a package, by its family of languages
    packaged: HashMap<(u8, &'a str), Vec<usize>>,
}

impl<'a> Index<'a> {
    fn new(units: &'a [Unit<'a>]) -> Self {
        let mut index = Index {
            units,
            at: HashMap::new(),
            in_dir: HashMap::new(),
            by_name: HashMap::new(),
            packaged: HashMap::new(),
        };
        for (i, unit) in units.iter().enumerate() {
            index.at.insert(unit.path, i);
            index.in_dir.entry(folder(unit.path)).or_default().push(i);
            index
                .by_name
                .entry(file_name(unit.path))
                .or_default()
                .push(i);
            for package in unit.packages {
                index
                    .packaged
                    .entry((unit.lang.family(), package.as_str()))
                    .or_default()
                    .push(i);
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

    /// The files whose path ends with `tail`, a whole name at a time. Of
    /// several, those that share most of their folders with `near`.
    fn ending(&self, tail: &str, near: &str) -> Vec<usize> {
        let tail = tail.trim_start_matches("./");
        let Some(named) = self.by_name.get(file_name(tail)) else {
            return Vec::new();
        };
        let found: Vec<usize> = named
            .iter()
            .copied()
            .filter(|&i| {
                let path = self.units[i].path;
                path == tail
                    || path
                        .strip_suffix(tail)
                        .is_some_and(|before| before.ends_with('/'))
            })
            .collect();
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
    /// in reach, though not imported as a file: the files of a package
    scope: Vec<usize>,
}

impl Led {
    fn file(i: Option<usize>) -> Led {
        Led {
            direct: i.into_iter().collect(),
            scope: Vec::new(),
        }
    }

    fn files(direct: Vec<usize>) -> Led {
        Led {
            direct,
            scope: Vec::new(),
        }
    }

    fn reach(scope: Vec<usize>) -> Led {
        Led {
            direct: Vec::new(),
            scope,
        }
    }

    fn is_empty(&self) -> bool {
        self.direct.is_empty() && self.scope.is_empty()
    }
}

/// Where every file's imports lead, in the order of `units`.
pub fn resolve(units: &[Unit], roots: &Roots) -> Vec<Reach> {
    let index = Index::new(units);
    let mut out: Vec<Reach> = Vec::with_capacity(units.len());
    for (i, unit) in units.iter().enumerate() {
        let mut reach = Reach::default();
        if unit.lang == Lang::Rust {
            rust_reach(&index, roots, unit, &mut reach);
        }
        for import in unit.imports {
            // led above, in an order of its own
            if unit.lang == Lang::Rust {
                break;
            }
            if import.from == LOCAL {
                reach.bind(&import.names, []);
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
                Lang::Go => go_led(&index, roots, &import.from),
                Lang::Java => java_led(&index, unit.lang, &import.from),
                Lang::C | Lang::Cpp => include_led(&index, unit.path, &import.from),
                Lang::CSharp => Led::reach(spaces(&index, unit.lang, &import.from, '.')),
                Lang::Ruby => ruby_led(&index, unit.path, &import.from),
                Lang::Php => php_led(&index, unit, &import.from),
            };
            // with no name said, all that is in it is taken. a script says
            // so itself, and may import a file for what it does alone
            let whole = import.whole
                || (import.names.is_empty()
                    && !matches!(unit.lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx));
            if led.is_empty() {
                // a name brought from a place that is not in the project
                if names_outside(unit.lang, &import.from) {
                    reach.bind(&import.names, []);
                }
                reach.wild |= whole && unit.lang == Lang::Python;
                continue;
            }
            reach.direct.extend(led.direct.iter().copied());
            let files: Vec<usize> = led.direct.into_iter().chain(led.scope).collect();
            reach.bind(&import.names, files.iter().copied());
            if whole {
                reach.open.extend(files);
            }
        }
        // what the language puts in reach with no import at all
        match unit.lang {
            Lang::Go => reach.open.extend(dir_mates(&index, unit)),
            Lang::Java => {
                if unit.packages.is_empty() {
                    reach.open.extend(dir_mates(&index, unit));
                }
                for package in unit.packages {
                    reach.open.extend(spaces(&index, unit.lang, package, '.'));
                }
            }
            Lang::CSharp | Lang::Php => {
                let between = if unit.lang == Lang::Php { '\\' } else { '.' };
                for package in unit.packages {
                    reach
                        .open
                        .extend(spaces(&index, unit.lang, package, between));
                    // code in `A.B.C` sees `A.B` and `A` too
                    if unit.lang == Lang::CSharp {
                        let mut outer = package.as_str();
                        while let Some((parent, _)) = outer.rsplit_once(between) {
                            reach
                                .open
                                .extend(spaces(&index, unit.lang, parent, between));
                            outer = parent;
                        }
                    }
                }
            }
            _ => {}
        }
        reach.direct.remove(&i);
        reach.open.remove(&i);
        for files in reach.named.values_mut() {
            files.remove(&i);
        }
        out.push(reach);
    }
    out
}

impl Reach {
    /// Says where names are from: `files`, or with none, nowhere in the project.
    fn bind(&mut self, names: &[String], files: impl IntoIterator<Item = usize> + Clone) {
        for name in names {
            self.named
                .entry(name.clone())
                .or_default()
                .extend(files.clone());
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

/// The other files of a file's folder, in its family of languages.
fn dir_mates(index: &Index, unit: &Unit) -> Vec<usize> {
    index
        .in_dir
        .get(folder(unit.path))
        .map(|files| {
            files
                .iter()
                .copied()
                .filter(|&j| index.units[j].lang.family() == unit.lang.family())
                .collect()
        })
        .unwrap_or_default()
}

/// The files that say they are part of the package or namespace `name`.
fn spaces(index: &Index, lang: Lang, name: &str, between: char) -> Vec<usize> {
    index
        .packaged
        .get(&(lang.family(), name.trim_matches(between)))
        .cloned()
        .unwrap_or_default()
}

/// Where a Rust file's own children are, and where its `super` is: the
/// folder its module's files are in, and the folder of the module above.
fn rust_dirs(path: &str) -> (String, Option<String>) {
    let dir = folder(path);
    // a file that is a crate's root, or a folder's `mod.rs`, has its
    // children beside it
    let root = matches!(stem(path), "mod" | "lib" | "main")
        || matches!(file_name(dir), "tests" | "examples" | "benches" | "bin")
        || path == "build.rs";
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
/// that holds a `lib.rs` or a `main.rs`. A file outside any is a crate of
/// its own, as a test is.
fn rust_root(index: &Index, path: &str) -> String {
    let mut dir = folder(path);
    loop {
        let rooted = ["lib.rs", "main.rs"]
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
    let (own, above) = rust_dirs(path);
    let parts: Vec<&str> = from.split("::").collect();
    let root = rust_root(index, path);
    let found = match parts[0] {
        "crate" => rust_module(index, &root, &parts[1..]),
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
                // a child module named without `self`, or a module of the
                // crate's root brought in by a `use super::*`
                let child = join(&own, first)
                    .and_then(|base| index.with(&base, &[".rs", "/mod.rs"]))
                    .map(|_| rust_module(index, &own, &parts));
                let at_root = || {
                    index
                        .with(&join(&root, first)?, &[".rs", "/mod.rs"])
                        .and_then(|_| rust_module(index, &root, &parts))
                };
                child.flatten().or_else(at_root)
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
    // the names the `use`s bring. a `let` binds a value: it is no start of
    // a path, though it may be spelled as a crate is
    let mut brought: HashMap<&str, Vec<usize>> = HashMap::new();
    for import in unit.imports.iter().filter(|import| !written_out(import)) {
        if import.from == LOCAL {
            reach.bind(&import.names, []);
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
        reach.bind(&import.names, files.iter().copied());
        if import.whole {
            reach.wild |= files.is_empty();
            reach.open.extend(files);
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
        reach.bind(&parts, files.iter().copied());
    }
}

const PY: [&str; 3] = [".py", "/__init__.py", ".pyi"];

/// The file of a Python module named from the top, looked for from the
/// file's own folder upward, then anywhere its whole path ends a file's.
fn python_module(index: &Index, path: &str, dotted: &str) -> Option<usize> {
    let rel = dotted.replace('.', "/");
    let mut dir = Some(folder(path));
    while let Some(at) = dir {
        if let Some(found) = join(at, &rel).and_then(|base| index.with(&base, &PY)) {
            return Some(found);
        }
        dir = (!at.is_empty()).then(|| folder(at));
    }
    // a package kept under `src/` or beside the tests
    let near = folder(path);
    [format!("{rel}.py"), format!("{rel}/__init__.py")]
        .iter()
        .find_map(|tail| match index.ending(tail, near).as_slice() {
            [one] => Some(*one),
            _ => None,
        })
}

fn python_led(index: &Index, path: &str, import: &Import) -> Led {
    let from = import.from.as_str();
    let dots = from.chars().take_while(|c| *c == '.').count();
    let rest = &from[dots..];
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
    let mut found: Vec<usize> = Vec::new();
    // `from a import b`: `b` may be a module of the package `a`
    for name in &import.names {
        let dotted = if rest.is_empty() {
            name.clone()
        } else {
            format!("{rest}.{name}")
        };
        found.extend(module(&dotted));
    }
    match module(rest) {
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
    // the nearest `tsconfig.json` above the file
    if let Some(aliases) = roots.scripts.iter().find(|a| under(path, &a.dir)) {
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
    for (name, dir, main) in &roots.packages {
        let Some(rest) = from.strip_prefix(name.as_str()) else {
            continue;
        };
        if rest.is_empty() {
            let entry = main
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

fn go_led(index: &Index, roots: &Roots, from: &str) -> Led {
    let of_dir = |dir: &str| -> Vec<usize> {
        index
            .in_dir
            .get(dir)
            .map(|files| {
                files
                    .iter()
                    .copied()
                    .filter(|&j| index.units[j].lang == Lang::Go)
                    .collect()
            })
            .unwrap_or_default()
    };
    for (module, dir) in &roots.go {
        let Some(rest) = from.strip_prefix(module.as_str()) else {
            continue;
        };
        if !(rest.is_empty() || rest.starts_with('/')) {
            continue;
        }
        if let Some(package) = join(dir, rest) {
            return Led::reach(of_dir(&package));
        }
    }
    // with no `go.mod` read: the folder the path's last parts name
    let parts: Vec<&str> = from.split('/').collect();
    for from_part in 0..parts.len() {
        let tail = parts[from_part..].join("/");
        let mut dirs: Vec<&str> = index
            .in_dir
            .keys()
            .copied()
            .filter(|dir| {
                *dir == tail
                    || dir
                        .strip_suffix(tail.as_str())
                        .is_some_and(|before| before.ends_with('/'))
            })
            .collect();
        dirs.sort_unstable();
        let found: Vec<usize> = dirs.into_iter().flat_map(of_dir).collect();
        if !found.is_empty() {
            // a single name such as `util` may be anyone's: only a path of
            // two parts or more is trusted to name a folder here
            return if parts.len() - from_part >= 2 || parts.len() == 1 {
                Led::reach(found)
            } else {
                Led::default()
            };
        }
    }
    Led::default()
}

fn java_led(index: &Index, lang: Lang, from: &str) -> Led {
    if let Some(package) = from.strip_suffix(".*") {
        return Led::reach(spaces(index, lang, package, '.'));
    }
    // `a.b.C`, or `a.b.C.member` of a static import: the class is the part
    // whose package some file says it is in
    let mut rest = from;
    while let Some((package, class)) = rest.rsplit_once('.') {
        let found: Vec<usize> = spaces(index, lang, package, '.')
            .into_iter()
            .filter(|&j| stem(index.units[j].path) == class)
            .collect();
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

fn ruby_led(index: &Index, path: &str, from: &str) -> Led {
    if let Some(name) = from.strip_prefix("lib:") {
        let tail = if name.ends_with(".rb") {
            name.to_string()
        } else {
            format!("{name}.rb")
        };
        return match index.ending(&tail, folder(path)).as_slice() {
            [one] => Led::file(Some(*one)),
            _ => Led::default(),
        };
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
    let named: Vec<usize> = spaces(index, unit.lang, &space, '\\')
        .into_iter()
        .filter(|&j| stem(index.units[j].path) == class)
        .collect();
    if !named.is_empty() {
        return Led::files(named);
    }
    // `use App\Models;` names a namespace: its files are in reach
    let whole = spaces(index, unit.lang, from, '\\');
    if !whole.is_empty() {
        return Led::reach(whole);
    }
    // no file says its namespace: by the folders the name spells out
    let tail = format!("{}.php", from.replace('\\', "/"));
    match index.ending(&tail, "").as_slice() {
        [one] => Led::file(Some(*one)),
        _ => Led::default(),
    }
}
