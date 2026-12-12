//! Topo: a map of the code, read from its syntax.
//!
//! Each source file in a language the map knows is parsed with tree-sitter,
//! and the names it defines and the names it uses are taken from it. A file
//! that uses a name another file defines depends on that file. Files are
//! ranked by how much of the rest depends on them, as a page is ranked by
//! the links to it, and a file changed in the last day starts higher: the
//! work at hand is likely near it.
//!
//! A link is trusted in three degrees. Where a file imports another, the
//! two are linked, with the names the one takes from the other: the import
//! says which file is meant (`imports.rs`). A name no import accounts for
//! links by its spelling alone, and only when one file defines it. A name
//! several files define, none of them imported, links none of them: it
//! counts a little in the ranking and is shown nowhere. A name an import
//! brings from outside the project links nothing at all. Types are not
//! worked out, so a method called on a value links nothing.
//!
//! What was read from each file is kept in `.ibexx/topo`, so a file is parsed
//! again only once its size or its time of change differ. The files are
//! walked as `search` walks them: `.gitignore` honoured, and hidden paths,
//! the store, git's folder, the person's own Ibexx folder and what their
//! `.ibexxignore` lists left out.
//!
//! One map keeps a set number of files, 20,000 unless the person's settings
//! say another (`"topo_files"`). Where more are read, all are ranked and
//! the lowest ranked are cut.

use crate::effects::Effect;
use crate::tools::{rel_display, resolve_read, walker, Tool, ToolCtx};

mod analyze;
pub mod git;
mod graph;
mod impact;
mod imports;
mod query;

pub use analyze::Analyze;
pub use graph::{
    file_facts, reached, trace, Defined, FileFacts, Graph, Link, Node, Reached, Together, Trace,
    GRAPH_FILES,
};
pub use impact::Impact;
pub use imports::Import;
pub use query::Query;

/// Give an agent the map: `topo` and the tools built on it.
pub fn register(tools: &mut crate::tools::Registry) {
    tools.register(std::sync::Arc::new(Topo));
    tools.register(std::sync::Arc::new(Impact));
    tools.register(std::sync::Arc::new(Analyze));
    tools.register(std::sync::Arc::new(Query));
}

/// How long the map at the top of a prompt may be, in characters. It is
/// sent with every request, used or not: in the test of it (test M) the
/// first map, half as long again and with four tools beside it, made every
/// request about 4,800 tokens larger.
const PROMPT_MAP_CHARS: usize = 4_000;
/// Names listed for each file in that map.
const PROMPT_DEFS: usize = 6;

/// The map for the top of an agent's prompt, or nothing when there is none.
/// Made once, when a session starts or is carried on, and kept for the
/// whole session: a map that changed every turn would change the prompt,
/// and the provider's cache of it would be lost each time. The tools show
/// the map as it is now.
pub fn prompt_map(ctx: &ToolCtx) -> String {
    prompt_map_within(ctx, PROMPT_WAIT)
}

/// As [`prompt_map`], waiting no longer than `wait` for the map. The first
/// reply is not held up by a folder that takes long to read: the session
/// starts without the map at the top, the tools still give it, and the map
/// goes on being made so that it is kept for next time.
pub fn prompt_map_within(ctx: &ToolCtx, wait: Duration) -> String {
    let (made, waiting) = std::sync::mpsc::channel();
    let theirs = ctx.clone();
    std::thread::spawn(move || {
        let _ = made.send(Map::build(&theirs));
    });
    let Ok(Ok(map)) = waiting.recv_timeout(wait) else {
        return String::new();
    };
    if map.is_empty() {
        return String::new();
    }
    format!(
        "\n\n## Code map\n\nThe files of this project the rest of the code uses most, each with its main definitions and the line each is on, as when this session started. A search for a name also says where it is defined and which files use it.\n\n{}",
        map.compact(PROMPT_MAP_CHARS)
    )
}

/// Whether a path the map or git names may be shown: it is there, and not
/// hidden, in the store or in the person's own folder.
fn visible(ctx: &ToolCtx, rel: &str) -> bool {
    resolve_read(ctx, rel).is_ok_and(|at| at.exists())
}
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tree_sitter_tags::{TagsConfiguration, TagsContext};

/// Raised when the cache's shape or what is kept of a file changes, so
/// that a cache an older build wrote is read again from the files. A
/// change of the queries needs no raise: they are hashed into the cache.
const CACHE_VERSION: u32 = 4;
/// A larger file is left out: at that size it is most likely generated or
/// bundled, and parsing it costs much for little.
const MAX_FILE_BYTES: u64 = 512 * 1024;
/// How many files one map reads before it stops, where the person's limit
/// is no higher: the files are ranked first and the limit cuts from the
/// bottom, so a low limit still has this many read and ranked.
const MAX_FILES: usize = crate::settings::TOPO_FILES as usize;
/// The most files and folders one walk looks at. A home folder opened as a
/// project holds millions, and the walk for one map took minutes.
const MAX_SEEN: usize = 200_000;
/// How long the start of a session waits for the map at the top of its
/// prompt. One that takes longer is finished behind the session and kept,
/// so the next session has it at once.
pub const PROMPT_WAIT: Duration = Duration::from_secs(3);
/// A file changed within this long is recent.
const RECENT: Duration = Duration::from_secs(24 * 60 * 60);
/// How much more weight a recent file starts the ranking with.
const RECENT_BOOST: f64 = 10.0;
/// A name defined in more files than this is generic: no line is said of it,
/// and the overview does not show it first.
const GENERIC_DEFINERS: usize = 5;
/// How much more a name counts in the ranking when the file that uses it
/// imports the file that defines it, against one linked by spelling alone.
const PROVEN_WEIGHT: f64 = 2.0;
/// What an import counts in the ranking by itself.
const IMPORT_WEIGHT: f64 = 1.0;
/// How far a name is followed through files that only hand it on, and what
/// is taken whole through what those take whole.
const HANDED_STEPS: usize = 3;
/// The most files one file is taken to have in reach with no name said.
const MOST_TAKEN: usize = 600;
/// The most brackets a file may have open at once and still be read. Code
/// is not written a tenth as deep, and the grammars take a time that grows
/// with the square of the depth: a file sixteen thousand deep took five
/// seconds, one a hundred thousand deep minutes, with every other map
/// waiting behind it.
const MAX_NESTING: usize = 2_000;
/// The most manifests one map reads to learn the project's roots.
const MAX_MANIFESTS: usize = 400;
/// Definitions shown for each file in the overview.
const DEFS_SHOWN: usize = 8;
/// Files the overview shows when no limit is given.
pub const DEFAULT_LIMIT: usize = 25;
/// Lines listed for each file where a name is used.
const LINES_SHOWN: usize = 10;
/// Files listed where a name is used, or in what a file uses.
const FILES_SHOWN: usize = 40;
/// Names listed for each file in what a file uses and what uses it.
const NAMES_SHOWN: usize = 8;
/// Definitions listed for one file.
const FILE_DEFS_SHOWN: usize = 200;
/// The longest line of source shown, in characters.
const MAX_TEXT: usize = 140;

const LANGUAGES: &str = "Rust, Python, JavaScript, TypeScript, Go, Java, C, C++, C#, Ruby and PHP";

/// The languages the map reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Lang {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    Go,
    Java,
    C,
    Cpp,
    CSharp,
    Ruby,
    Php,
}

// put before the grammar's query, so it wins where both match a name: an
// associated type such as `type Err = String;` defined `Err` for every file
// that returns `Err(..)`
// and `x.find()` calls a method, never the free function `find`
const RUST_FIRST: &str = r#"
(declaration_list (type_item name: (type_identifier) @ignore))
(call_expression function: (field_expression field: (field_identifier) @name)) @reference.method
"#;

// a function in a class is a method, called on a value of the class
const PYTHON_FIRST: &str = r#"
(class_definition body: (block (function_definition name: (identifier) @name) @definition.method))
(class_definition body: (block (decorated_definition definition: (function_definition name: (identifier) @name) @definition.method)))
"#;

const PHP_FIRST: &str = r#"
(method_declaration name: (name) @name) @definition.method
"#;

// its query takes a call or a `new` only by a qualified name
const PHP_MORE: &str = r#"
(function_call_expression function: (name) @name) @reference.call
(object_creation_expression (name) @name) @reference.class
"#;

// what the grammars' own queries leave out: the uses of types, imports,
// constants, and for C and C++ any use at all
const RUST_MORE: &str = r#"
(const_item name: (identifier) @name) @definition.constant
(static_item name: (identifier) @name) @definition.constant
(type_identifier) @name @reference.type
(scoped_identifier path: (identifier) @name) @reference.type
(call_expression function: (scoped_identifier name: (identifier) @name)) @reference.call
(use_declaration argument: (scoped_identifier name: (identifier) @name)) @reference.import
(use_list (identifier) @name) @reference.import
(use_list (scoped_identifier name: (identifier) @name)) @reference.import
(use_as_clause path: (scoped_identifier name: (identifier) @name)) @reference.import
"#;

const PYTHON_MORE: &str = r#"
(import_statement name: (dotted_name (identifier) @name)) @reference.module
(import_statement name: (aliased_import alias: (identifier) @name)) @reference.module
(import_from_statement name: (aliased_import alias: (identifier) @name)) @reference.module
(import_from_statement name: (dotted_name (identifier) @name)) @reference.import
(import_from_statement name: (aliased_import name: (dotted_name (identifier) @name))) @reference.import
(class_definition superclasses: (argument_list (identifier) @name)) @reference.class
(type (identifier) @name) @reference.type
"#;

const JS_MORE: &str = r#"
(import_specifier name: (identifier) @name) @reference.import
(import_clause (identifier) @name) @reference.module
(namespace_import (identifier) @name) @reference.module
"#;

const TS_MORE: &str = r#"
(type_alias_declaration name: (type_identifier) @name) @definition.type
(enum_declaration name: (identifier) @name) @definition.type
(type_identifier) @name @reference.type
"#;

const JAVA_MORE: &str = r#"
(enum_declaration name: (identifier) @name) @definition.type
(record_declaration name: (identifier) @name) @definition.class
(type_identifier) @name @reference.type
(import_declaration (scoped_identifier name: (identifier) @name)) @reference.import
"#;

const C_MORE: &str = r#"
(preproc_function_def name: (identifier) @name) @definition.macro
(call_expression function: (identifier) @name) @reference.call
(call_expression function: (field_expression field: (field_identifier) @name)) @reference.call
(type_identifier) @name @reference.type
"#;

const CPP_MORE: &str = r#"
(namespace_definition name: (namespace_identifier) @name) @definition.module
(call_expression function: (qualified_identifier name: (identifier) @name)) @reference.call
(call_expression function: (template_function name: (identifier) @name)) @reference.call
"#;

const CSHARP_MORE: &str = r#"
(struct_declaration name: (identifier) @name) @definition.class
(enum_declaration name: (identifier) @name) @definition.type
(record_declaration name: (identifier) @name) @definition.class
(invocation_expression function: (identifier) @name) @reference.call
"#;

impl Lang {
    pub const ALL: [Lang; 12] = [
        Lang::Rust,
        Lang::Python,
        Lang::JavaScript,
        Lang::TypeScript,
        Lang::Tsx,
        Lang::Go,
        Lang::Java,
        Lang::C,
        Lang::Cpp,
        Lang::CSharp,
        Lang::Ruby,
        Lang::Php,
    ];

    /// The language of a file, by its name.
    pub fn of(path: &Path) -> Option<Lang> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        // minified code is made by a tool, for no one to read
        if name.contains(".min.") {
            return None;
        }
        Some(match name.rsplit_once('.')?.1 {
            "rs" => Lang::Rust,
            "py" | "pyi" => Lang::Python,
            "js" | "mjs" | "cjs" | "jsx" => Lang::JavaScript,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "go" => Lang::Go,
            "java" => Lang::Java,
            "c" | "h" => Lang::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Lang::Cpp,
            "cs" => Lang::CSharp,
            "rb" => Lang::Ruby,
            "php" => Lang::Php,
            _ => return None,
        })
    }

    /// Languages whose files can use each other's names: a Rust file calling
    /// `format!` does not use a `format` some TypeScript defines.
    fn family(self) -> u8 {
        match self {
            Lang::JavaScript | Lang::TypeScript | Lang::Tsx => 0,
            Lang::C | Lang::Cpp => 1,
            other => other as u8 + 2,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Lang::Rust => "Rust",
            Lang::Python => "Python",
            Lang::JavaScript => "JavaScript",
            Lang::TypeScript | Lang::Tsx => "TypeScript",
            Lang::Go => "Go",
            Lang::Java => "Java",
            Lang::C => "C",
            Lang::Cpp => "C++",
            Lang::CSharp => "C#",
            Lang::Ruby => "Ruby",
            Lang::Php => "PHP",
        }
    }

    /// The grammar and the queries that take names out of a file.
    pub fn build(self) -> Result<TagsConfiguration, tree_sitter_tags::Error> {
        let (language, tags, locals) = self.parts();
        TagsConfiguration::new(language, &tags, locals)
    }

    /// The grammar, the tags query and the locals query.
    fn parts(self) -> (tree_sitter::Language, String, &'static str) {
        let mut locals = "";
        // every grammar comes through `grammar`, which knows where they are
        let grammar = |lang: Lang| grammar(lang).expect("the grammars were found before reading");
        let (language, queries): (tree_sitter::Language, Vec<String>) = match self {
            Lang::Rust => (
                grammar(Lang::Rust),
                vec![
                    RUST_FIRST.into(),
                    tree_sitter_rust::TAGS_QUERY.into(),
                    RUST_MORE.into(),
                ],
            ),
            Lang::Python => (
                grammar(Lang::Python),
                vec![
                    PYTHON_FIRST.into(),
                    tree_sitter_python::TAGS_QUERY.into(),
                    PYTHON_MORE.into(),
                ],
            ),
            Lang::JavaScript => (
                grammar(Lang::JavaScript),
                vec![tree_sitter_javascript::TAGS_QUERY.into(), JS_MORE.into()],
            ),
            // typescript's own query has only what javascript lacks
            Lang::TypeScript | Lang::Tsx => (
                if self == Lang::Tsx {
                    grammar(Lang::Tsx)
                } else {
                    grammar(Lang::TypeScript)
                },
                vec![
                    tree_sitter_javascript::TAGS_QUERY.into(),
                    tree_sitter_typescript::TAGS_QUERY.into(),
                    JS_MORE.into(),
                    TS_MORE.into(),
                ],
            ),
            Lang::Go => (grammar(Lang::Go), vec![tree_sitter_go::TAGS_QUERY.into()]),
            Lang::Java => (
                grammar(Lang::Java),
                vec![tree_sitter_java::TAGS_QUERY.into(), JAVA_MORE.into()],
            ),
            Lang::C => (
                grammar(Lang::C),
                vec![tree_sitter_c::TAGS_QUERY.into(), C_MORE.into()],
            ),
            Lang::Cpp => (
                grammar(Lang::Cpp),
                vec![
                    tree_sitter_cpp::TAGS_QUERY.into(),
                    C_MORE.into(),
                    CPP_MORE.into(),
                ],
            ),
            // the shipped query captures `@module`, which the tags reader refuses
            Lang::CSharp => (
                grammar(Lang::CSharp),
                vec![
                    tree_sitter_c_sharp::TAGS_QUERY
                        .lines()
                        .filter(|line| !line.trim_end().ends_with("@module"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    CSHARP_MORE.into(),
                ],
            ),
            // its query leaves out the names a method binds, which this marks
            Lang::Ruby => {
                locals = tree_sitter_ruby::LOCALS_QUERY;
                (
                    grammar(Lang::Ruby),
                    vec![tree_sitter_ruby::TAGS_QUERY.into()],
                )
            }
            Lang::Php => (
                grammar(Lang::Php),
                vec![
                    PHP_FIRST.into(),
                    tree_sitter_php::TAGS_QUERY.into(),
                    PHP_MORE.into(),
                ],
            ),
        };
        (language, queries.join("\n"), locals)
    }

    /// Built once. A query that does not build leaves the language unread.
    fn config(self) -> Option<&'static TagsConfiguration> {
        static CONFIGS: [OnceLock<Option<TagsConfiguration>>; 12] = [const { OnceLock::new() }; 12];
        CONFIGS[self as usize]
            .get_or_init(|| self.build().ok())
            .as_ref()
    }
}

/// The grammar for a language, from inside the program.
#[cfg(not(feature = "split-grammars"))]
fn grammar(lang: Lang) -> Result<tree_sitter::Language, String> {
    Ok(match lang {
        Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
        Lang::Python => tree_sitter_python::LANGUAGE.into(),
        Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        Lang::Go => tree_sitter_go::LANGUAGE.into(),
        Lang::Java => tree_sitter_java::LANGUAGE.into(),
        Lang::C => tree_sitter_c::LANGUAGE.into(),
        Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
        Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
        Lang::Ruby => tree_sitter_ruby::LANGUAGE.into(),
        Lang::Php => tree_sitter_php::LANGUAGE_PHP.into(),
    })
}

/// The grammar for a language, from the grammars' own file beside the
/// program, opened the first time the map needs one.
#[cfg(feature = "split-grammars")]
fn grammar(lang: Lang) -> Result<tree_sitter::Language, String> {
    use tree_sitter_language::LanguageFn;
    type Pick = unsafe extern "C" fn(u32) -> *const ();
    static FILE: OnceLock<Result<libloading::Library, String>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        // beside the program, unless IBEXX_GRAMMARS names the file
        let name = libloading::library_filename("ibexx_grammars");
        let at = std::env::var_os("IBEXX_GRAMMARS")
            .filter(|given| !given.is_empty())
            .map(PathBuf::from)
            .or_else(|| Some(std::env::current_exe().ok()?.parent()?.join(&name)))
            .ok_or_else(|| "the program's own folder is not known".to_string())?;
        let shown = at.display().to_string();
        // SAFETY: the file is the one built beside this program, from grammars/
        let file = unsafe { libloading::Library::new(&at) }.map_err(|error| {
            format!("the code map reads code with the grammars in {shown}, which did not open: {error}. It comes with this program; put it back beside it")
        })?;
        // SAFETY: a function of no arguments, as grammars/lib.rs defines it
        let revision = unsafe { file.get::<unsafe extern "C" fn() -> u32>(b"ibexx_grammars_revision") }
            .map(|revision| unsafe { revision() })
            .map_err(|_| format!("{shown} is not the grammars of this program"))?;
        if revision != GRAMMARS_REVISION {
            return Err(format!("{shown} is from another build of this program"));
        }
        Ok(file)
    });
    let file = file.as_ref().map_err(Clone::clone)?;
    // SAFETY: as grammars/lib.rs defines it, and the revision matched
    let pick = unsafe { file.get::<Pick>(b"ibexx_grammar") }.map_err(|e| e.to_string())?;
    let table = unsafe { pick(lang as u32) };
    if table.is_null() {
        return Err(format!("the grammars have no {}", lang.name()));
    }
    // a function that hands back the table the file already gave
    thread_local! {
        static HANDED: std::cell::Cell<*const ()> = const { std::cell::Cell::new(std::ptr::null()) };
    }
    unsafe extern "C" fn handed() -> *const () {
        HANDED.with(|handed| handed.get())
    }
    HANDED.with(|handed| handed.set(table));
    // SAFETY: `handed` returns the grammar's static table, set just above
    Ok(unsafe { LanguageFn::from_raw(handed) }.into())
}

/// The revision of grammars/lib.rs this program reads.
#[cfg(feature = "split-grammars")]
const GRAMMARS_REVISION: u32 = 1;

/// Whether the grammars can be had: always from inside the program, and from
/// the file beside it when it is there. Said before the map is made.
pub fn grammars_ready() -> Result<(), String> {
    grammar(Lang::Rust).map(|_| ())
}

/// A name a file defines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Def {
    pub name: String,
    /// `function`, `class`, `method` and so on, as the grammar's query says.
    pub kind: String,
    pub line: u32,
    /// The last line of the definition, its body included.
    #[serde(default)]
    pub end: u32,
    /// The line it is on, trimmed.
    pub text: String,
}

/// What was read from one file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tags {
    pub defs: Vec<Def>,
    /// Each name used, with the lines it is used on.
    pub refs: BTreeMap<String, Vec<u32>>,
    /// Each method called on a value, where the syntax says that is what a
    /// call is, with its lines. It can only be a method's name.
    pub methods: BTreeMap<String, Vec<u32>>,
    /// What the file imports, as its text says it.
    pub imports: Vec<Import>,
    /// The package or namespace the file says it is part of.
    pub packages: Vec<String>,
    /// The names used through a name an import brought, as `dumps` in
    /// `json.dumps(..)`: they are from where that import is from.
    pub via: BTreeMap<String, BTreeSet<String>>,
}

/// The names a file of this language defines and uses.
pub fn tags(lang: Lang, source: &[u8]) -> Tags {
    thread_local! {
        static CONTEXT: std::cell::RefCell<TagsContext> = std::cell::RefCell::new(TagsContext::new());
    }
    CONTEXT.with(|context| tags_with(&mut context.borrow_mut(), lang, source))
}

fn tags_with(context: &mut TagsContext, lang: Lang, source: &[u8]) -> Tags {
    let mut out = Tags::default();
    let Some(config) = lang.config() else {
        return out;
    };
    // such a file is kept as one that says nothing
    if nested_past(source, MAX_NESTING) {
        return out;
    }
    let Ok((found, _)) = context.generate_tags(config, source, None) else {
        return out;
    };
    let newlines: Vec<usize> = source
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i)
        .collect();
    // the names this file imports, and its uses, held until those are known
    let mut imported: HashSet<String> = HashSet::new();
    let mut uses: Vec<(String, u32, &str, usize)> = Vec::new();
    for tag in found.flatten() {
        let Some(name) = source
            .get(tag.name_range.clone())
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(str::trim)
        else {
            continue;
        };
        // a name is one word. some queries take more, such as a whole import path
        if name.is_empty()
            || name.len() > 100
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '?' | '!'))
        {
            continue;
        }
        let line = tag.span.start.row as u32 + 1;
        if tag.is_definition {
            let text = source
                .get(tag.line_range.clone())
                .map(String::from_utf8_lossy)
                .unwrap_or_default();
            // the range is the whole definition: where it ends is its last byte's line
            let last = tag.range.end.saturating_sub(1).min(source.len());
            let end = line_of(&newlines, last).max(line);
            out.defs.push(Def {
                name: name.to_string(),
                kind: config.syntax_type_name(tag.syntax_type_id).to_string(),
                line,
                end,
                text: shorten(text.trim()),
            });
        } else {
            let kind = config.syntax_type_name(tag.syntax_type_id);
            if matches!(kind, "module" | "import") {
                imported.insert(name.to_string());
            }
            // a module's name is a handle for calls, not a use of anything here
            if kind != "module" {
                uses.push((name.to_string(), line, kind, tag.name_range.start));
            }
        }
    }
    let by_receiver = matches!(
        lang,
        Lang::Python | Lang::JavaScript | Lang::TypeScript | Lang::Tsx
    );
    let mut stated = imports::read(lang, &String::from_utf8_lossy(source));
    // the names the file's imports brought: what is reached through one
    let brought: HashSet<&str> = stated
        .imports
        .iter()
        .filter(|import| import.from != imports::LOCAL && import.from != imports::EXPORTS)
        .flat_map(|import| import.names.iter().map(String::as_str))
        .collect();
    for (name, line, kind, at) in uses {
        if let Some(through) = receiver(source, at).filter(|recv| brought.contains(recv)) {
            out.via
                .entry(through.to_string())
                .or_default()
                .insert(name.clone());
        }
        // `x.join()` calls a method of `x`, unless `x` is a module the file
        // imports: then it may be a function of that module
        let method = kind == "method"
            || (by_receiver
                && kind == "call"
                && receiver(source, at)
                    .is_some_and(|recv| !imported.contains(recv) && !brought.contains(recv)))
            // Rust reaches a module's function with `::`: a dot is a method,
            // and what is reached through a type, as `EventLog::read(..)` or
            // `Lookup::Read { .. }`, is that type's
            || (lang == Lang::Rust
                && ((kind == "call" && receiver(source, at).is_some()) || of_type(source, at)));
        let into = if method {
            &mut out.methods
        } else {
            &mut out.refs
        };
        into.entry(name).or_default().push(line);
    }
    out.defs
        .sort_by(|a, b| (a.line, &a.name).cmp(&(b.line, &b.name)));
    out.defs
        .dedup_by(|a, b| a.line == b.line && a.name == b.name);
    // a definition's own name, where the use query took it too, is no use
    let defined: HashSet<(u32, &str)> = out
        .defs
        .iter()
        .map(|def| (def.line, def.name.as_str()))
        .collect();
    for refs in [&mut out.refs, &mut out.methods] {
        for (name, lines) in refs.iter_mut() {
            lines.sort_unstable();
            lines.dedup();
            lines.retain(|line| !defined.contains(&(*line, name.as_str())));
        }
        refs.retain(|_, lines| !lines.is_empty());
    }
    // of the names the file binds itself, only one it also uses can be
    // taken for another file's
    drop(brought);
    for import in &mut stated.imports {
        if import.from == imports::LOCAL {
            import.names.retain(|name| out.refs.contains_key(name));
        }
    }
    stated
        .imports
        .retain(|import| import.from != imports::LOCAL || !import.names.is_empty());
    out.imports = stated.imports;
    out.packages = stated.packages;
    out
}

/// Whether more than `most` brackets are open at once anywhere in the file.
/// Counted over the bytes as they are, a bracket in a string as any other:
/// it only has to tell code from what no one wrote.
fn nested_past(source: &[u8], most: usize) -> bool {
    let mut open = 0usize;
    for byte in source {
        match byte {
            b'{' | b'(' | b'[' => {
                open += 1;
                if open > most {
                    return true;
                }
            }
            b'}' | b')' | b']' => open = open.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// The 1-based line of a byte, from where the line breaks are.
fn line_of(newlines: &[usize], at: usize) -> u32 {
    newlines.partition_point(|&n| n < at) as u32 + 1
}

/// For a name reached with a dot, as in `paths.join`, what is just before
/// the dot: `paths`, or nothing when that is a call or a string. None when
/// the name is not reached with a dot.
fn receiver(source: &[u8], at: usize) -> Option<&str> {
    let before = source[..at].trim_ascii_end();
    let before = before.strip_suffix(b".")?.trim_ascii_end();
    let start = before
        .iter()
        .rposition(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')))
        .map_or(0, |i| i + 1);
    Some(std::str::from_utf8(&before[start..]).unwrap_or(""))
}

/// Whether the name at `at` is reached through a type, as `read` in
/// `EventLog::read`: a type's name starts with a capital.
fn of_type(source: &[u8], at: usize) -> bool {
    let Some(before) = source[..at].trim_ascii_end().strip_suffix(b"::") else {
        return false;
    };
    let before = before.trim_ascii_end();
    let start = before
        .iter()
        .rposition(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(0, |i| i + 1);
    before[start..].first().is_some_and(u8::is_ascii_uppercase)
}

fn shorten(text: &str) -> String {
    if text.chars().count() <= MAX_TEXT {
        return text.to_string();
    }
    let cut: String = text.chars().take(MAX_TEXT).collect();
    format!("{cut}...")
}

/// One file as the cache keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    lang: Lang,
    size: u64,
    /// Time of change, in nanoseconds since 1970.
    modified: u64,
    #[serde(default)]
    defs: Vec<Def>,
    #[serde(default)]
    refs: BTreeMap<String, Vec<u32>>,
    #[serde(default)]
    methods: BTreeMap<String, Vec<u32>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    imports: Vec<Import>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    packages: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    via: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    version: u32,
    /// What the queries were, hashed: a cache read with other queries is
    /// read again from the files.
    #[serde(default)]
    queries: String,
    files: BTreeMap<String, Entry>,
}

fn cache_file(data: &Path) -> PathBuf {
    data.join("topo").join("cache.json")
}

fn queries_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        for lang in Lang::ALL {
            let (_, tags, locals) = lang.parts();
            hasher.update(tags.as_bytes());
            hasher.update(locals.as_bytes());
        }
        hasher
            .finalize()
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    })
}

/// The cache, or none: one that cannot be read is built again.
fn load(path: &Path) -> Cache {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok())
        .filter(|cache| cache.version == CACHE_VERSION && cache.queries == queries_hash())
        .unwrap_or_default()
}

/// Written whole and then moved into place, so another run reading it at
/// the same time never sees half of it. A cache that cannot be written only
/// costs the next map its parsing again.
fn save(path: &Path, cache: &Cache) {
    let Some(dir) = path.parent() else {
        return;
    };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(text) = serde_json::to_vec(cache) else {
        return;
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let temp = dir.join(format!("cache.{}.{nanos}.tmp", std::process::id()));
    if fs::write(&temp, text).is_ok() && fs::rename(&temp, path).is_err() {
        let _ = fs::remove_file(&temp);
    }
}

fn nanos(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

/// A file found on the walk.
struct Found {
    rel: String,
    path: PathBuf,
    lang: Lang,
    size: u64,
    modified: u64,
    recent: bool,
}

struct MapFile {
    path: String,
    lang: Lang,
    recent: bool,
    defs: Vec<Def>,
    refs: BTreeMap<String, Vec<u32>>,
    methods: BTreeMap<String, Vec<u32>>,
    imports: Vec<Import>,
    packages: Vec<String>,
    via: BTreeMap<String, BTreeSet<String>>,
    /// commits in the history read that changed it
    changes: u32,
}

impl MapFile {
    /// The innermost definition a line is in, if any: who makes a call on it.
    fn enclosing(&self, line: u32) -> Option<&Def> {
        self.defs
            .iter()
            .filter(|def| def.line <= line && line <= def.end)
            .min_by_key(|def| def.end - def.line)
    }

    /// The lines a name is used on, as a name or as a method called.
    fn lines_of(&self, name: &str) -> Vec<u32> {
        let mut lines: Vec<u32> = self
            .refs
            .get(name)
            .into_iter()
            .chain(self.methods.get(name))
            .flatten()
            .copied()
            .collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }
}

/// The files, what each defines and uses, and how they rank.
pub struct Map {
    files: Vec<MapFile>,
    /// name to the files that define it
    definers: HashMap<String, Vec<usize>>,
    /// name to the files that use it
    users: HashMap<String, Vec<usize>>,
    /// the family and name of each name whose uses are trusted as links
    strong: HashSet<(u8, String)>,
    /// for each file, the other files it uses, with the names it takes from
    /// each: the files it imports, and those a name only they define leads
    /// to. no name where a file is imported and none of its names matched
    uses: Vec<BTreeMap<usize, BTreeSet<String>>>,
    /// for each file, the other files that use it, by the same links
    used_by: Vec<BTreeSet<usize>>,
    /// for each file, those of the files it uses that an import of its own
    /// leads to. the rest are used by a name's spelling alone
    proven: Vec<BTreeSet<usize>>,
    rank: Vec<f64>,
    /// file indices, best ranked first
    order: Vec<usize>,
    /// files found past the most one map reads
    left_out: usize,
    /// files read and ranked below the most the map keeps, and dropped
    cut: usize,
    /// the most files this map keeps
    limit: usize,
    /// the walk stopped at the most it looks at, with more of the folder unseen
    cut_short: bool,
    /// what git's history says, empty outside a repository
    history: git::History,
}

/// What goes before the map's words on what a message names.
pub const NOTE_HEAD: &str = "[From the harness, not typed by the person: what the code map holds on the names and files this message mentions. A line is `name: file:line`, then the files that use it. `read_file` with `symbol` reads one definition alone.]";
/// How many names, and how many files, one such note takes up.
const NOTE_NAMES: usize = 6;
const NOTE_FILES: usize = 4;
/// How many files that use a name are listed by path.
const NOTE_USERS: usize = 4;
/// How many files that change with a file are listed.
const NOTE_PARTNERS: usize = 3;
/// The most such a note may hold, in characters.
const NOTE_CHARS: usize = 1_800;
/// Words that are a file's name in many projects and mean no file in a
/// sentence: "run the tests", "the main thing".
const PLAIN_WORDS: [&str; 8] = [
    "test", "tests", "main", "index", "init", "util", "utils", "setup",
];

/// A word of a message that may name code.
struct Word {
    text: String,
    /// written as code: between backticks, or with `(` after it
    as_code: bool,
}

/// The words of a message that may name a file or a definition, in the
/// order they come.
fn mentioned(text: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut in_ticks = false;
    let mut word = String::new();
    let mut word_in_ticks = false;
    let mut chars = text.chars().peekable();
    let of_word =
        |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '/' | '\\' | ':' | '-' | '$');
    while let Some(c) = chars.next() {
        if of_word(c) {
            if word.is_empty() {
                word_in_ticks = in_ticks;
            }
            word.push(c);
        }
        let ends = !of_word(c) || chars.peek().is_none();
        if ends && !word.is_empty() {
            let called = c == '(';
            // a sentence's own stops and colons are not part of the word
            let text = word
                .trim_matches(|c: char| matches!(c, '.' | ':' | '-' | '/' | '\\'))
                .to_string();
            if !text.is_empty() {
                words.push(Word {
                    text,
                    as_code: word_in_ticks || called,
                });
            }
            word.clear();
        }
        if c == '`' {
            in_ticks = !in_ticks;
        }
    }
    words
}

/// A file's name without its folders and its ending.
fn stem_of(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.split('.').next().unwrap_or(name)
}

/// Drop the map kept of `workspace`: what it was made from no longer holds,
/// as when the person's ignore file changed.
pub(crate) fn forget(workspace: &Path) {
    LAST.lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|((folder, _), _, _)| folder != workspace);
}

/// The map this program made last of `workspace`, if it made one.
fn kept(workspace: &Path) -> Option<Arc<Map>> {
    let last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    last.iter()
        .find(|((made_for, _), _, _)| made_for == workspace)
        .map(|(_, _, map)| map.clone())
}

/// What the code map holds on the names and files a message of the person's
/// mentions, for the agent to read beside it. The map is read again first,
/// for no longer than `wait`: lines move as files are edited. Nothing when
/// the message names nothing the map holds, or while a path is hidden.
pub fn note_for(ctx: &ToolCtx, text: &str, wait: Duration) -> Option<String> {
    if ctx.rules.has_hidden() {
        return None;
    }
    let (made, waiting) = std::sync::mpsc::channel();
    let theirs = ctx.clone();
    std::thread::spawn(move || {
        let _ = made.send(Map::build(&theirs));
    });
    let map = match waiting.recv_timeout(wait) {
        Ok(Ok(map)) => map,
        _ => kept(&ctx.workspace)?,
    };
    // git's history names files the map's walk never met: one the person's
    // ignore file lists is not named as what a file changes with
    map.note_seen(text, &|rel| visible(ctx, rel))
}

/// What the map this program made last of `workspace` says of `name`, in
/// one line, for a search of that name. No map is made for the asking.
pub fn said_of(workspace: &Path, name: &str) -> Option<String> {
    kept(workspace)?.line_on_name(name)
}

/// How many definitions of one name in a file are shown before the rest are only listed.
const SYMBOLS_SHOWN: usize = 3;
/// How many lines of comment or attribute above a definition come with it.
const LEAD_LINES: usize = 30;

/// One definition out of a file's text, by its name: the lines it is on,
/// with the comment or attributes right above it. `Type.method` or
/// `Type::method` picks the method inside that type. Reading one function
/// of a long file took the whole file, or a guess at its lines.
pub fn definition_in(path: &Path, rel: &str, text: &str, symbol: &str) -> Result<String> {
    let Some(lang) = Lang::of(path) else {
        bail!("`symbol` reads definitions in {LANGUAGES} files, and {rel} is not one: use `offset` and `limit`");
    };
    if let Err(problem) = grammars_ready() {
        bail!("{problem}");
    }
    let symbol = symbol.trim();
    let parts: Vec<&str> = symbol
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '?' | '!')))
        .filter(|part| !part.is_empty())
        .collect();
    let Some(&name) = parts.last() else {
        bail!("`symbol` is empty");
    };
    let defs = tags(lang, text.as_bytes()).defs;
    let mut found: Vec<&Def> = defs.iter().filter(|def| def.name == name).collect();
    // `Type.method`: the one that belongs to that type
    if parts.len() > 1 {
        let owner = parts[parts.len() - 2];
        let word = |line: &str| {
            line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|part| part == owner)
        };
        let all: Vec<&str> = text.lines().collect();
        let inside: Vec<&Def> = found
            .iter()
            .copied()
            .filter(|def| {
                // inside a definition of that name, as a method of a class is
                let within = defs.iter().any(|outer| {
                    outer.name == owner
                        && outer.line <= def.line
                        && def.end.max(def.line) <= outer.end
                });
                // named on its own line, as a Go receiver or `Type::method` is
                let on_line = word(&def.text);
                // or under the nearest `impl` above it, as a Rust method is
                let under = all[..(def.line as usize).saturating_sub(1).min(all.len())]
                    .iter()
                    .rev()
                    .find(|line| line.trim_start().starts_with("impl"))
                    .is_some_and(|line| word(line));
                within || on_line || under
            })
            .collect();
        if !inside.is_empty() {
            found = inside;
        }
    }
    if found.is_empty() {
        let mut names: Vec<&str> = defs.iter().map(|def| def.name.as_str()).collect();
        names.dedup();
        let more = names.len().saturating_sub(40);
        names.truncate(40);
        if names.is_empty() {
            bail!("{rel} defines nothing the code map reads; use `offset` and `limit`");
        }
        bail!(
            "{rel} does not define `{name}`. It defines: {}{}",
            names.join(", "),
            if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            }
        );
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    for def in found.iter().take(SYMBOLS_SHOWN) {
        let last = (def.end.max(def.line) as usize).min(lines.len());
        let mut first = def.line as usize;
        // the comment, attributes or decorators that stand right above it
        while first > 1 && def.line as usize - first < LEAD_LINES {
            let above = lines[first - 2].trim_start();
            let leads = [
                "///", "//!", "//", "#[", "#!", "#", "/**", "/*", "*", "@", "\"\"\"",
            ];
            if above.is_empty() || !leads.iter().any(|lead| above.starts_with(lead)) {
                break;
            }
            first -= 1;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!("{rel}:{first}-{last} ({})\n", def.kind));
        out.push_str(&lines[first - 1..last].join("\n"));
    }
    if found.len() > SYMBOLS_SHOWN {
        let rest: Vec<String> = found[SYMBOLS_SHOWN..]
            .iter()
            .map(|def| def.line.to_string())
            .collect();
        out.push_str(&format!(
            "\n\n{} more definitions of `{name}` in {rel}, on lines {}: name the type too, or read by `offset`.",
            rest.len(),
            rest.join(", ")
        ));
    }
    Ok(out)
}

/// What a change to a file reaches, by the map this program made last of
/// `workspace`: each definition whose own line the change touched or took
/// away, and the other files that use it. Nothing when the change stays
/// inside bodies, when nothing else uses what changed, or when no map was
/// made here. Said with the edit, where the agent is looking: it never
/// asked the map's tools what a change reaches.
pub fn reach_of_change(workspace: &Path, path: &Path, before: &str, after: &str) -> Option<String> {
    let map = kept(workspace)?;
    let lang = Lang::of(path)?;
    let rel = path
        .strip_prefix(workspace)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    let at = map.files.iter().position(|file| file.path == rel)?;
    // the lines of the text before that the change touched: all but what
    // the two texts share at their start and at their end
    let (was, now): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    let head = was.iter().zip(&now).take_while(|(a, b)| a == b).count();
    let tail = was[head..]
        .iter()
        .rev()
        .zip(now[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (from, to) = (head + 1, was.len() - tail);
    if from > to {
        return None;
    }
    let family = lang.family();
    let mut said = Vec::new();
    for def in tags(lang, before.as_bytes()).defs {
        let line = def.line as usize;
        if line < from || line > to {
            continue;
        }
        // the line it stands on is still there, word for word: the change was around it
        let own = was[line - 1].trim();
        if now[head..now.len() - tail]
            .iter()
            .any(|kept| kept.trim() == own)
        {
            continue;
        }
        let Some(definers) = map.definers.get(&def.name) else {
            continue;
        };
        if definers.len() > GENERIC_DEFINERS {
            continue;
        }
        let users: Vec<usize> = map
            .by_rank(map.users.get(&def.name).map(Vec::as_slice).unwrap_or(&[]))
            .into_iter()
            .filter(|&i| {
                i != at
                    && map.files[i].lang.family() == family
                    && definers.binary_search(&i).is_err()
            })
            .collect();
        if users.is_empty() {
            continue;
        }
        let shown: Vec<&str> = users
            .iter()
            .take(NOTE_USERS)
            .map(|&i| map.files[i].path.as_str())
            .collect();
        let mut one = format!(
            "`{}` is used in {} other file{}: {}",
            def.name,
            users.len(),
            if users.len() == 1 { "" } else { "s" },
            shown.join(", ")
        );
        if users.len() > shown.len() {
            one.push_str(&format!(" and {} more", users.len() - shown.len()));
        }
        said.push(one);
        if said.len() == 3 {
            break;
        }
    }
    if said.is_empty() {
        return None;
    }
    Some(format!(
        "Code map: this changed the line a definition stands on. {}.",
        said.join("; ")
    ))
}

/// The files that define `name`, by the map made last of `workspace`.
pub fn defined_in(workspace: &Path, name: &str) -> Vec<String> {
    let Some(map) = kept(workspace) else {
        return Vec::new();
    };
    map.definers
        .get(name)
        .map(|files| files.iter().map(|&i| map.files[i].path.clone()).collect())
        .unwrap_or_default()
}

/// The maps made last, the newest first: what each was made from, and the
/// size and time of the cache on disk it left. A few are kept, one for each
/// folder: the project the program works in, and a helper's copy of it,
/// whose map would otherwise push the project's own out.
static LAST: Mutex<Vec<(MadeFrom, OnDisk, Arc<Map>)>> = Mutex::new(Vec::new());
/// How many folders' maps are kept. A window with several tabs has a
/// folder each, helpers sent together a copy each, and a consult agent asks
/// for its folder's map at every question: with three kept, a fourth
/// folder pushed the first one's map out, and it was read from disk again.
const LAST_KEPT: usize = 8;

/// What a map was made from: its workspace, and a hash of its files as found.
type MadeFrom = (PathBuf, u64);

/// The files that use `path`, by the map this program made last of
/// `workspace`: the best ranked first, `most` at the most. Nothing when no
/// map of it has been made here. No map is made for the asking: this is
/// called at every edit, and a map takes seconds on a large project. The
/// one kept may be a few edits old, and who uses a file seldom changes
/// that fast.
pub fn last_users(workspace: &Path, path: &Path, most: usize) -> Vec<PathBuf> {
    let last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    let Some((_, _, map)) = last
        .iter()
        .find(|((made_for, _), _, _)| made_for == workspace)
    else {
        return Vec::new();
    };
    let Ok(rel) = path.strip_prefix(workspace) else {
        return Vec::new();
    };
    let rel = rel.to_string_lossy().replace('\\', "/");
    let Some(at) = map.files.iter().position(|file| file.path == rel) else {
        return Vec::new();
    };
    let mut users: Vec<usize> = map.used_by[at].iter().copied().collect();
    users.sort_by(|a, b| map.rank[*b].total_cmp(&map.rank[*a]).then(a.cmp(b)));
    users
        .into_iter()
        .take(most)
        .map(|user| workspace.join(&map.files[user].path))
        .collect()
}

/// A file's size and time, when it is there.
type OnDisk = Option<(u64, u64)>;

/// One file that defines a name, and what it says of that name.
struct Definer {
    file: usize,
    family: u8,
    /// it defines the name as a method
    method: bool,
    /// it keeps the name to itself
    private: bool,
    /// it shares the name with its own folder only
    folder_only: bool,
    /// it defines the name as something other than a method
    plain: bool,
}

impl Map {
    /// Walk the workspace, read what changed since the cache was written,
    /// and rank the files.
    pub fn build(ctx: &ToolCtx) -> Result<Arc<Map>> {
        // said once and plainly, not as a file that failed to read
        grammars_ready().map_err(anyhow::Error::msg)?;
        // one at a time: several consult agents sent in one reply each ask
        // for the map at once, and each would read every file. the ones that
        // wait find the first one's map kept
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|held| held.into_inner());
        let now = SystemTime::now();
        // the most files the map keeps: the caller's word, or the person's
        // settings. files are read up to the larger of that and the usual
        // most, so a small limit cuts by rank and not by where the walk
        // happened to stop
        let limit = ctx.map_files.unwrap_or_else(|| {
            let set = crate::settings::load(ctx.home.as_deref())
                .ok()
                .and_then(|set| set.topo_files);
            crate::settings::topo_files(set)
        });
        let read_most = limit.max(MAX_FILES);
        let mut found = Vec::new();
        // the files that say where the project's own crates, modules and
        // packages are rooted: an import that names one is led by them
        let mut manifests: Vec<(String, PathBuf, u64, u64)> = Vec::new();
        let mut left_out = 0;
        let (mut looked_at, mut cut_short) = (0usize, false);
        let mut walk = walker(&ctx.workspace, ctx);
        // in the same order every time, so the files past the limit are too
        walk.sort_by_file_name(|a, b| a.cmp(b));
        for dent in walk.build() {
            let Ok(dent) = dent else {
                continue;
            };
            looked_at += 1;
            if looked_at > MAX_SEEN {
                cut_short = true;
                break;
            }
            // a link is not followed: it can lead out of the project
            if !dent.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            if dent.file_name().to_str().is_some_and(imports::is_manifest) {
                let rel = rel_display(ctx, dent.path());
                // a package someone else wrote names nothing of the project's
                let vendored = rel.split('/').any(|part| part == "node_modules");
                if let (false, true, Ok(meta)) =
                    (vendored, manifests.len() < MAX_MANIFESTS, dent.metadata())
                {
                    if meta.len() <= MAX_FILE_BYTES && !crate::snapshot::only_in_cloud(&meta) {
                        let modified = meta.modified().ok().map(nanos).unwrap_or(0);
                        manifests.push((rel, dent.path().to_path_buf(), meta.len(), modified));
                    }
                }
                continue;
            }
            let Some(lang) = Lang::of(dent.path()) else {
                continue;
            };
            let Ok(meta) = dent.metadata() else {
                continue;
            };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            // reading it would download it: OneDrive and iCloud keep such
            // files as names only until they are opened
            if crate::snapshot::only_in_cloud(&meta) {
                continue;
            }
            if found.len() >= read_most {
                left_out += 1;
                continue;
            }
            let modified = meta.modified().ok();
            found.push(Found {
                rel: rel_display(ctx, dent.path()),
                path: dent.path().to_path_buf(),
                lang,
                size: meta.len(),
                modified: modified.map(nanos).unwrap_or(0),
                // a time ahead of the clock is a file just changed on a clock that runs fast
                recent: modified
                    .is_some_and(|at| now.duration_since(at).map_or(true, |age| age <= RECENT)),
            });
        }
        found.sort_by(|a, b| a.rel.cmp(&b.rel));
        manifests.sort();

        // the map made last in this program, when nothing it was made from
        // has changed: the same files, sizes, times and recent marks, and the
        // same commit. made afresh for every call, it took seconds each time
        // on a large project
        let head = git::head(&ctx.workspace);
        let mut seen = DefaultHasher::new();
        for file in &found {
            (&file.rel, file.lang, file.size, file.modified, file.recent).hash(&mut seen);
        }
        (left_out, cut_short, &head, limit).hash(&mut seen);
        // a crate renamed, or a path alias changed, leads imports elsewhere
        for (rel, _, size, modified) in &manifests {
            (rel, size, modified).hash(&mut seen);
        }
        // and the cache on disk as it was left: written by another program,
        // or by hand, it is read again
        let cache_path = cache_file(&ctx.data);
        let on_disk = |path: &Path| {
            fs::metadata(path)
                .ok()
                .map(|meta| (meta.len(), meta.modified().ok().map(nanos).unwrap_or(0)))
        };
        let made_from = (ctx.workspace.clone(), seen.finish());
        if let Some((_, _, map)) = LAST
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|(from, disk, _)| *from == made_from && *disk == on_disk(&cache_path))
        {
            return Ok(map.clone());
        }

        let mut old = load(&cache_path);
        let mut entries: Vec<Option<Entry>> = Vec::with_capacity(found.len());
        let mut to_read = Vec::new();
        for (i, file) in found.iter().enumerate() {
            match old.files.remove(&file.rel) {
                Some(entry)
                    if entry.lang == file.lang
                        && entry.size == file.size
                        && entry.modified == file.modified =>
                {
                    entries.push(Some(entry))
                }
                _ => {
                    to_read.push(i);
                    entries.push(None);
                }
            }
        }
        // what is left in the old cache is gone from the project, or hidden now
        let changed = !to_read.is_empty() || !old.files.is_empty();
        for (i, tags) in read_all(&found, &to_read) {
            let file = &found[i];
            entries[i] = Some(Entry {
                lang: file.lang,
                size: file.size,
                modified: file.modified,
                defs: tags.defs,
                refs: tags.refs,
                methods: tags.methods,
                imports: tags.imports,
                packages: tags.packages,
                via: tags.via,
            });
        }
        let cache = Cache {
            version: CACHE_VERSION,
            queries: queries_hash().to_string(),
            files: found
                .iter()
                .zip(entries)
                .filter_map(|(file, entry)| Some((file.rel.clone(), entry?)))
                .collect(),
        };
        if changed {
            save(&cache_path, &cache);
        }
        let recent: HashSet<&str> = found
            .iter()
            .filter(|file| file.recent)
            .map(|file| file.rel.as_str())
            .collect();
        let history = head
            .and_then(|head| git::history_at(&ctx.workspace, &ctx.data, head))
            .unwrap_or_default();
        let files = cache
            .files
            .into_iter()
            .map(|(path, entry)| MapFile {
                recent: recent.contains(path.as_str()),
                changes: history.changes.get(&path).copied().unwrap_or(0),
                path,
                lang: entry.lang,
                defs: entry.defs,
                refs: entry.refs,
                methods: entry.methods,
                imports: entry.imports,
                packages: entry.packages,
                via: entry.via,
            })
            .collect();
        let read: Vec<(String, String)> = manifests
            .iter()
            .filter_map(|(rel, path, _, _)| {
                Some((rel.clone(), crate::standing::decoded(&fs::read(path).ok()?)))
            })
            .collect();
        let roots = imports::Roots::of(&read);
        let mut map = Map::from_files(files, left_out, history, &roots);
        if map.files.len() > limit {
            // ranked among all that were read, then the best kept: the map
            // is made again from those alone, so that nothing in it points
            // at a file that is gone from it
            let keep: HashSet<usize> = map.order[..limit].iter().copied().collect();
            let cut = map.files.len() - limit;
            let Map { files, history, .. } = map;
            let files = files
                .into_iter()
                .enumerate()
                .filter(|(i, _)| keep.contains(i))
                .map(|(_, file)| file)
                .collect();
            map = Map::from_files(files, left_out, history, &roots);
            map.cut = cut;
        }
        map.limit = limit;
        map.cut_short = cut_short;
        let map = Arc::new(map);
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        // one map for each folder, the newest first
        last.retain(|((folder, _), _, _)| *folder != made_from.0);
        last.insert(0, (made_from, on_disk(&cache_path), map.clone()));
        last.truncate(LAST_KEPT);
        drop(last);
        Ok(map)
    }

    fn from_files(
        mut files: Vec<MapFile>,
        left_out: usize,
        history: git::History,
        roots: &imports::Roots,
    ) -> Map {
        let n = files.len();
        // a checkout or a fresh clone changes most files at once: that says
        // nothing of where the work is
        if files.iter().filter(|file| file.recent).count() * 2 > n {
            for file in &mut files {
                file.recent = false;
            }
        }
        let mut definers: HashMap<String, Vec<usize>> = HashMap::new();
        let mut users: HashMap<String, Vec<usize>> = HashMap::new();
        // for each family and name: how many files define it, and whether
        // any defines it as something other than a method
        let mut defined: HashMap<(u8, &str), (usize, bool)> = HashMap::new();
        // the names each file defines as a method, and as anything else
        let mut method_names: Vec<HashSet<&str>> = vec![HashSet::new(); n];
        let mut plain_names: Vec<HashSet<&str>> = vec![HashSet::new(); n];
        // the names each file keeps to itself, and those it shares only
        // with its own folder
        let mut private: Vec<HashSet<&str>> = vec![HashSet::new(); n];
        let mut folder_only: Vec<HashSet<&str>> = vec![HashSet::new(); n];
        for (i, file) in files.iter().enumerate() {
            let mut names: BTreeMap<&str, bool> = BTreeMap::new();
            let mut shared: HashMap<&str, Reach> = HashMap::new();
            // what a JavaScript or TypeScript module exports by a list.
            // none where the file is no module: a script's names are all's.
            // asked of those languages alone: no other has modules of this kind
            let exported: Option<HashSet<&str>> = file
                .imports
                .iter()
                .filter(|_| matches!(file.lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx))
                .find(|import| import.from == imports::EXPORTS)
                .map(|import| import.names.iter().map(String::as_str).collect());
            for def in &file.defs {
                *names.entry(def.name.as_str()).or_default() |= def.kind != "method";
                if def.kind == "method" {
                    method_names[i].insert(def.name.as_str());
                } else if !(file.lang == Lang::Rust && def.kind == "module") {
                    // `mod x;` says a file is there. who uses `x` uses that
                    // file, and its imports say so
                    plain_names[i].insert(def.name.as_str());
                }
                let reach = shared.entry(def.name.as_str()).or_insert(Reach::File);
                let kept = exported.as_ref().is_some_and(|exported| {
                    def.kind != "method"
                        && !def.text.starts_with("export")
                        && !exported.contains(def.name.as_str())
                });
                *reach = (*reach).max(if kept {
                    Reach::File
                } else {
                    reach_of(file.lang, def)
                });
            }
            for (name, reach) in shared {
                match reach {
                    Reach::File => private[i].insert(name),
                    Reach::Folder => folder_only[i].insert(name),
                    Reach::All => false,
                };
            }
            for (name, not_method) in names {
                definers.entry(name.to_string()).or_default().push(i);
                let seen = defined.entry((file.lang.family(), name)).or_default();
                seen.0 += 1;
                seen.1 |= not_method;
            }
            let used: BTreeSet<&String> = file.refs.keys().chain(file.methods.keys()).collect();
            for name in used {
                users.entry(name.clone()).or_default().push(i);
            }
        }
        // the names the overview shows first: those few files define, and
        // not only as a method
        let strong: HashSet<(u8, String)> = defined
            .iter()
            .filter(|(_, &(count, not_method))| not_method && count <= GENERIC_DEFINERS)
            .map(|(&(family, name), _)| (family, name.to_string()))
            .collect();
        // where each file's imports lead, and which names they bring from
        // outside the project
        let units: Vec<imports::Unit> = files
            .iter()
            .map(|file| imports::Unit {
                path: &file.path,
                lang: file.lang,
                imports: &file.imports,
                packages: &file.packages,
            })
            .collect();
        let imports::Resolved { reaches, sets_of } = imports::resolve(&units, roots);
        let taken: Vec<BTreeSet<usize>> = (0..n).map(|i| taken_whole(&reaches, i)).collect();
        let mut uses: Vec<BTreeMap<usize, BTreeSet<String>>> = vec![BTreeMap::new(); n];
        let mut used_by: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        let mut proven: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        let mut edges: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); n];
        // what each file that defines a name says of it, worked out once per
        // name. asked afresh for every file that uses the name, a common one
        // such as `get` cost millions of lookups, and the map seconds
        let mut said: HashMap<&str, Vec<Definer>> = HashMap::new();
        for (name, defined_in) in &definers {
            let name = name.as_str();
            let of = |j: usize| Definer {
                file: j,
                family: files[j].lang.family(),
                method: method_names[j].contains(name),
                private: private[j].contains(name),
                folder_only: folder_only[j].contains(name),
                plain: plain_names[j].contains(name),
            };
            said.insert(name, defined_in.iter().map(|&j| of(j)).collect());
        }
        for (i, file) in files.iter().enumerate() {
            let family = file.lang.family();
            let here = folder(&file.path);
            let reach = &reaches[i];
            // where each name an import accounts for is from, and with it
            // the names reached through one, as `dumps` in `json.dumps(..)`
            let mut from: HashMap<&str, imports::Sources> = reach
                .named
                .iter()
                .map(|(name, from)| (name.as_str(), from.clone()))
                .collect();
            for (through, names) in &file.via {
                if let Some(handle) = reach.named.get(through) {
                    for name in names {
                        from.entry(name.as_str()).or_default().add(handle);
                    }
                }
            }
            // a name the file defines itself is, where it uses it, its own
            let own: HashSet<&str> = file.defs.iter().map(|def| def.name.as_str()).collect();
            let as_name = file.refs.iter().map(|(name, lines)| (name, lines, false));
            let as_method = file.methods.iter().map(|(name, lines)| (name, lines, true));
            for (name, lines, method) in as_name.chain(as_method) {
                if own.contains(name.as_str()) {
                    continue;
                }
                let Some(defined_in) = said.get(name.as_str()) else {
                    continue;
                };
                // used often counts for more, though not in proportion
                let mut weight = (lines.len() as f64).sqrt();
                // a leading underscore says private, in several languages
                if name.starts_with('_') {
                    weight *= 0.1;
                }
                let open: Vec<&Definer> = defined_in
                    .iter()
                    .filter(|d| {
                        d.file != i
                            && d.family == family
                            && (!method || d.method)
                            && !d.private
                            && (!d.folder_only || folder(&files[d.file].path) == here)
                    })
                    .collect();
                // which of them the name can be trusted to mean. a method is
                // called on a value whose type the map does not know: none
                let plain: Vec<usize> = open
                    .iter()
                    .filter(|d| !method && d.plain)
                    .map(|d| d.file)
                    .collect();
                let follow = |from: &imports::Sources| {
                    handed_on(
                        name,
                        from,
                        &plain,
                        defined_in,
                        &plain_names,
                        &reaches,
                        &taken,
                        &sets_of,
                    )
                };
                let (meant, by_import) = match from.get(name.as_str()) {
                    _ if method => (Vec::new(), false),
                    // an import says where the name is from: the file that
                    // defines it there, or no file of the project at all
                    Some(files) => match follow(files) {
                        (meant, _) if meant.is_empty() => continue,
                        (meant, _) => (meant, true),
                    },
                    // in reach with no name said: a package, a `use a::*`
                    None => match (follow(&reach.open), plain.len()) {
                        ((meant, _), _) if !meant.is_empty() => (meant, true),
                        // what was taken whole has the name from elsewhere
                        ((_, true), _) => continue,
                        // no import, and one file alone defines it
                        (_, 1) if !reach.wild => (plain, false),
                        // a header and the file it declares are one definer
                        _ if one_unit(&files, &plain) => (plain, false),
                        // it could be any of them
                        _ => (Vec::new(), false),
                    },
                };
                if meant.is_empty() {
                    for definer in open {
                        *edges[i].entry(definer.file).or_default() += weight * 0.1;
                    }
                    continue;
                }
                for j in meant {
                    *edges[i].entry(j).or_default() += if by_import {
                        weight * PROVEN_WEIGHT
                    } else {
                        weight
                    };
                    uses[i].entry(j).or_default().insert(name.clone());
                    used_by[j].insert(i);
                    if by_import {
                        proven[i].insert(j);
                    }
                }
            }
            // a file that is imported is used, whether or not a name of its
            // own was matched
            for &j in &reach.direct {
                *edges[i].entry(j).or_default() += IMPORT_WEIGHT;
                uses[i].entry(j).or_default();
                used_by[j].insert(i);
                proven[i].insert(j);
            }
        }
        // where a reader likely begins: a file changed today, and one that
        // changes often, though a file changed a hundred times does not
        // start a hundred times higher
        let start: Vec<f64> = files
            .iter()
            .map(|file| {
                let recent = if file.recent { RECENT_BOOST } else { 1.0 };
                recent * (1.0 + (file.changes as f64).ln_1p())
            })
            .collect();
        let rank = page_rank(&edges, &start);
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| {
            rank[b]
                .total_cmp(&rank[a])
                .then_with(|| files[a].path.cmp(&files[b].path))
        });
        Map {
            files,
            definers,
            users,
            strong,
            uses,
            used_by,
            proven,
            rank,
            order,
            left_out,
            cut: 0,
            limit: MAX_FILES,
            cut_short: false,
            history,
        }
    }

    /// How many other files depend on file `i`, directly or through others.
    fn depend_in_all(&self, i: usize) -> usize {
        let mut seen: HashSet<usize> = HashSet::from([i]);
        let mut next: Vec<usize> = vec![i];
        while let Some(at) = next.pop() {
            for &user in &self.used_by[at] {
                if seen.insert(user) {
                    next.push(user);
                }
            }
        }
        seen.len() - 1
    }

    /// How many files the map holds.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// How many files were read, ranked below the most the map keeps, and
    /// dropped from it.
    pub fn cut(&self) -> usize {
        self.cut
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The files, best ranked first.
    pub fn ranked(&self) -> Vec<&str> {
        self.order
            .iter()
            .map(|&i| self.files[i].path.as_str())
            .collect()
    }

    fn used_by_words(&self, i: usize) -> String {
        let direct = match self.used_by[i].len() {
            0 => return "used by no other file".to_string(),
            1 => "used by 1 file".to_string(),
            n => format!("used by {n} files"),
        };
        // the files that use those, and so on: what a change here can reach
        match self.depend_in_all(i) {
            all if all > self.used_by[i].len() => format!("{direct}, {all} in all"),
            _ => direct,
        }
    }

    fn header(&self, i: usize) -> String {
        let file = &self.files[i];
        let recent = if file.recent {
            ", changed in the last day"
        } else {
            ""
        };
        format!("{} ({}{recent})", file.path, self.used_by_words(i))
    }

    /// The files most of the code depends on, each with its most used definitions.
    pub fn overview(&self, limit: usize) -> String {
        if self.files.is_empty() {
            return format!(
                "No source files were found here in a language the map reads: {LANGUAGES}."
            );
        }
        let mut langs: BTreeMap<&str, usize> = BTreeMap::new();
        for file in &self.files {
            *langs.entry(file.lang.name()).or_default() += 1;
        }
        let mut langs: Vec<(&str, usize)> = langs.into_iter().collect();
        langs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let langs: Vec<String> = langs
            .iter()
            .map(|(lang, n)| format!("{lang} {n}"))
            .collect();
        let mut out = format!(
            "{} files mapped: {}. Files the rest of the code uses most come first; files changed in the last day rank higher.\n",
            self.files.len(),
            langs.join(", ")
        );
        let with_defs: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|&i| !self.files[i].defs.is_empty())
            .collect();
        for &i in with_defs.iter().take(limit) {
            out.push('\n');
            out.push_str(&self.header(i));
            out.push('\n');
            let file = &self.files[i];
            for def in self.main_defs(i, DEFS_SHOWN) {
                out.push_str(&format!("  {}: {}\n", def.line, def.text));
            }
            if file.defs.len() > DEFS_SHOWN {
                out.push_str(&format!("  and {} more\n", file.defs.len() - DEFS_SHOWN));
            }
        }
        if with_defs.len() > limit {
            out.push_str(&format!(
                "\n{} more files define something; a larger `limit` shows more.\n",
                with_defs.len() - limit
            ));
        }
        if self.cut > 0 {
            out.push_str(&format!(
                "\n{} files were cut: the map keeps the {} best ranked (`\"topo_files\"` in your settings).\n",
                self.cut, self.limit
            ));
        }
        if self.left_out > 0 {
            out.push_str(&format!(
                "\n{} files were left out: one map reads {} at most.\n",
                self.left_out,
                self.limit.max(MAX_FILES)
            ));
        }
        if self.cut_short {
            out.push_str(&format!(
                "\nThis folder holds more than {MAX_SEEN} files and folders: the map covers the first {MAX_SEEN} and stops there.\n"
            ));
        }
        out
    }

    /// The `n` definitions of file `i` other files use most, by strong
    /// links first, in the order of the file.
    fn main_defs(&self, i: usize, n: usize) -> Vec<&Def> {
        let mut shown = self.ranked_defs(i);
        shown.truncate(n);
        shown.sort_by_key(|def| def.line);
        shown
    }

    /// The definitions of file `i`, those other files use most first.
    fn ranked_defs(&self, i: usize) -> Vec<&Def> {
        let file = &self.files[i];
        let family = file.lang.family();
        let mut defs: Vec<(DefKey, &Def)> = file
            .defs
            .iter()
            .map(|def| {
                let reach = reach_of(file.lang, def);
                // the users of another thing of the same name, where this one is private
                let users = if reach == Reach::File {
                    0
                } else {
                    self.other_users(&def.name, i)
                };
                let strong = self.strong.contains(&(family, def.name.clone()));
                let key = (
                    if strong { users } else { 0 },
                    reach,
                    def.kind != "method",
                    users,
                );
                (key, def)
            })
            .collect();
        defs.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.line.cmp(&b.1.line)));
        defs.into_iter().map(|(_, def)| def).collect()
    }

    /// The map for the top of a prompt, at most `budget` characters: the
    /// best ranked files, one line each, with their main names.
    fn compact(&self, budget: usize) -> String {
        let mut out = String::new();
        let mut listed = 0;
        let with_defs: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|&i| !self.files[i].defs.is_empty())
            .collect();
        for &i in &with_defs {
            // each name with its line: the place to read, with no look-up
            let names: Vec<String> = self
                .main_defs(i, PROMPT_DEFS)
                .iter()
                .map(|def| format!("{}:{}", def.name, def.line))
                .collect();
            let line = format!(
                "{} ({}): {}\n",
                self.files[i].path,
                self.used_by_words(i),
                names.join(", ")
            );
            if out.len() + line.len() > budget {
                break;
            }
            out.push_str(&line);
            listed += 1;
        }
        if with_defs.len() > listed {
            out.push_str(&format!("and {} more files\n", with_defs.len() - listed));
        }
        out
    }

    /// How many files other than `i`, of its family, use `name` without
    /// defining it themselves.
    fn other_users(&self, name: &str, i: usize) -> usize {
        let family = self.files[i].lang.family();
        let defining = self.definers.get(name);
        self.users
            .get(name)
            .map(|files| {
                files
                    .iter()
                    .filter(|&&j| {
                        // the files that define a name are in order and once
                        // each: looked through one by one, a common name such
                        // as `get` took seconds on a large project
                        j != i
                            && self.files[j].lang.family() == family
                            && !defining.is_some_and(|d| d.binary_search(&j).is_ok())
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    fn by_rank(&self, files: &[usize]) -> Vec<usize> {
        let mut files = files.to_vec();
        files.sort_by(|&a, &b| {
            self.rank[b]
                .total_cmp(&self.rank[a])
                .then_with(|| self.files[a].path.cmp(&self.files[b].path))
        });
        files
    }

    /// One line on a name: where it is defined, and which files use it.
    /// Nothing for a name no file defines, or one so many define that the
    /// line would say nothing: `new`, `get`.
    pub fn line_on_name(&self, name: &str) -> Option<String> {
        let definers = self.definers.get(name)?;
        if definers.is_empty() || definers.len() > GENERIC_DEFINERS {
            return None;
        }
        let ranked = self.by_rank(definers);
        let at = ranked[0];
        let file = &self.files[at];
        let def = file.defs.iter().find(|def| def.name == name)?;
        let mut out = format!("`{name}`: {}:{} ({})", file.path, def.line, def.kind);
        if ranked.len() > 1 {
            let others: Vec<String> = ranked[1..]
                .iter()
                .take(2)
                .filter_map(|&i| {
                    let def = self.files[i].defs.iter().find(|def| def.name == name)?;
                    Some(format!("{}:{}", self.files[i].path, def.line))
                })
                .collect();
            out.push_str(&format!(", also {}", others.join(", ")));
            if ranked.len() > 3 {
                out.push_str(&format!(" and {} more", ranked.len() - 3));
            }
        }
        // a use in another family of languages is of another thing of that name
        let family = file.lang.family();
        let users: Vec<usize> = self
            .by_rank(self.users.get(name).map(Vec::as_slice).unwrap_or(&[]))
            .into_iter()
            .filter(|&i| {
                self.files[i].lang.family() == family && definers.binary_search(&i).is_err()
            })
            .collect();
        match users.len() {
            0 => {
                // kept to its own file: what calls it there, by name
                let mut callers: Vec<&str> = Vec::new();
                for line in file.lines_of(name) {
                    if let Some(by) = file.enclosing(line).filter(|by| by.name != name) {
                        if !callers.contains(&by.name.as_str()) {
                            callers.push(&by.name);
                        }
                    }
                }
                if callers.is_empty() {
                    out.push_str("; no other file uses it");
                } else {
                    let more = callers.len().saturating_sub(NOTE_USERS);
                    callers.truncate(NOTE_USERS);
                    out.push_str(&format!(
                        "; used only in its own file, by {}",
                        callers.join(", ")
                    ));
                    if more > 0 {
                        out.push_str(&format!(" and {more} more"));
                    }
                }
            }
            n => {
                let shown: Vec<&str> = users
                    .iter()
                    .take(NOTE_USERS)
                    .map(|&i| self.files[i].path.as_str())
                    .collect();
                out.push_str(&format!(
                    "; used in {n} file{}: {}",
                    if n == 1 { "" } else { "s" },
                    shown.join(", ")
                ));
                if n > shown.len() {
                    out.push_str(&format!(" and {} more", n - shown.len()));
                }
            }
        }
        Some(out)
    }

    /// One line on a file: who uses it, what it defines, and what git's
    /// history says changes with it.
    fn line_on_file(&self, i: usize, see: &dyn Fn(&str) -> bool) -> String {
        let file = &self.files[i];
        let mut out = format!("{}: {}", file.path, self.used_by_words(i));
        let defs: Vec<String> = self
            .main_defs(i, PROMPT_DEFS)
            .iter()
            .map(|def| format!("{}:{}", def.name, def.line))
            .collect();
        if !defs.is_empty() {
            out.push_str(&format!("; defines {}", defs.join(", ")));
        }
        if let Some(partners) = self.history.partners.get(&file.path) {
            let with: Vec<&str> = partners
                .iter()
                .map(|partner| partner.path.as_str())
                .filter(|path| see(path))
                .take(NOTE_PARTNERS)
                .collect();
            if !with.is_empty() {
                out.push_str(&format!("; usually changes with {}", with.join(", ")));
            }
        }
        out
    }

    /// The files a word of a message means: a path, or the end of one, as
    /// written; best ranked first.
    fn files_named(&self, word: &str) -> Vec<usize> {
        let want = word.replace('\\', "/");
        // `src/app.py:12` and `src/app.py:12:5` are that file
        let mut want = want.trim_start_matches("./");
        while let Some((path, line)) = want.rsplit_once(':') {
            if line.is_empty() || !line.chars().all(|c| c.is_ascii_digit()) {
                break;
            }
            want = path;
        }
        if want.len() < 3 || !want.contains(['/', '.']) {
            return Vec::new();
        }
        let ending = format!("/{want}");
        let found: Vec<usize> = (0..self.files.len())
            .filter(|&i| self.files[i].path == want || self.files[i].path.ends_with(&ending))
            .collect();
        self.by_rank(&found)
    }

    /// What the map knows of the names and files a message mentions: where
    /// each is defined, which files use it, what changes with it. Nothing
    /// when the message names nothing the map holds. The whole map costs
    /// its length with every request; this is only what the message at hand
    /// points at, said once.
    pub fn note_on(&self, text: &str) -> Option<String> {
        self.note_seen(text, &|_| true)
    }

    /// As [`Map::note_on`], naming a file git's history gives only where
    /// `see` lets it be shown.
    pub fn note_seen(&self, text: &str, see: &dyn Fn(&str) -> bool) -> Option<String> {
        let mut names: Vec<String> = Vec::new();
        let mut files: Vec<usize> = Vec::new();
        for word in mentioned(text) {
            for i in self.files_named(&word.text).into_iter().take(2) {
                if !files.contains(&i) {
                    files.push(i);
                }
            }
            // `Store::open`, `store.open()`, `a/b.py:12`: each part is looked at
            for part in word
                .text
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .filter(|part| part.len() >= 3)
            {
                let like_code = word.as_code
                    || part.contains('_')
                    || part.chars().any(|c| c.is_ascii_digit())
                    || part.chars().skip(1).any(char::is_uppercase);
                if like_code && self.definers.contains_key(part) && !names.iter().any(|n| n == part)
                {
                    names.push(part.to_string());
                }
            }
            // a plain word that is one file's name: "the session store" and session.rs
            if !word.as_code
                && word.text.len() >= 4
                && word.text.chars().all(|c| c.is_ascii_lowercase())
            {
                let stem: Vec<usize> = (0..self.files.len())
                    .filter(|&i| stem_of(&self.files[i].path) == word.text)
                    .collect();
                if stem.len() == 1
                    && !PLAIN_WORDS.contains(&word.text.as_str())
                    && !files.contains(&stem[0])
                {
                    files.push(stem[0]);
                }
            }
        }
        let mut lines: Vec<String> = names
            .iter()
            .filter_map(|name| self.line_on_name(name))
            .take(NOTE_NAMES)
            .collect();
        lines.extend(
            files
                .iter()
                .take(NOTE_FILES)
                .map(|&i| self.line_on_file(i, see)),
        );
        if lines.is_empty() {
            return None;
        }
        let mut out = String::from(NOTE_HEAD);
        for line in lines {
            if out.len() + line.len() > NOTE_CHARS {
                break;
            }
            out.push('\n');
            out.push_str(&line);
        }
        Some(out)
    }

    /// Where a name is defined and where it is used.
    pub fn find(&self, name: &str) -> String {
        let name = name.trim();
        let known = |want: &str| self.definers.contains_key(want) || self.users.contains_key(want);
        // as written, then its last part: `Store::open` or `store.open` is `open`
        let last = name
            .rsplit(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '?' | '!')))
            .find(|part| !part.is_empty())
            .unwrap_or(name);
        for want in [name, last] {
            if known(want) {
                return self.describe_name(want);
            }
        }
        let lower = last.to_lowercase();
        let mut names: Vec<&String> = self.definers.keys().chain(self.users.keys()).collect();
        names.sort();
        names.dedup();
        if let Some(found) = names.iter().find(|n| n.to_lowercase() == lower) {
            return self.describe_name(found);
        }
        let mut close: Vec<&str> = self
            .definers
            .keys()
            .filter(|n| n.to_lowercase().contains(&lower))
            .map(String::as_str)
            .collect();
        close.sort();
        if close.is_empty() {
            return format!(
                "`{name}` is not defined or used in the {} files the map reads. Names are taken from {LANGUAGES} code; `search` finds any text.",
                self.files.len()
            );
        }
        let more = close.len().saturating_sub(20);
        close.truncate(20);
        let mut out = format!(
            "`{name}` is not defined or used here. Names defined here that contain it: {}",
            close.join(", ")
        );
        if more > 0 {
            out.push_str(&format!(", and {more} more"));
        }
        out.push('.');
        out
    }

    fn describe_name(&self, name: &str) -> String {
        let mut out = String::new();
        let defined_in = self.by_rank(self.definers.get(name).map(Vec::as_slice).unwrap_or(&[]));
        if defined_in.is_empty() {
            out.push_str(&format!(
                "`{name}` is not defined in the files the map reads; it may come from a library.\n"
            ));
        } else {
            out.push_str(&format!("`{name}` is defined in:\n"));
            for &i in &defined_in {
                let file = &self.files[i];
                for def in file.defs.iter().filter(|def| def.name == name) {
                    out.push_str(&format!(
                        "  {}:{}: {} ({})\n",
                        file.path, def.line, def.text, def.kind
                    ));
                }
            }
        }
        // a use in a language it is not defined in is of another thing of that name
        let families: BTreeSet<u8> = defined_in
            .iter()
            .map(|&i| self.files[i].lang.family())
            .collect();
        let used_in: Vec<usize> = self
            .by_rank(self.users.get(name).map(Vec::as_slice).unwrap_or(&[]))
            .into_iter()
            .filter(|&i| families.is_empty() || families.contains(&self.files[i].lang.family()))
            .collect();
        match used_in.len() {
            0 => out.push_str("No file uses it.\n"),
            1 => out.push_str("Used in 1 file:\n"),
            n => out.push_str(&format!("Used in {n} files:\n")),
        }
        for &i in used_in.iter().take(FILES_SHOWN) {
            let file = &self.files[i];
            let lines = file.lines_of(name);
            // by the definition each use is in: who calls it, and where
            let mut callers: Vec<(String, Vec<u32>)> = Vec::new();
            for &line in lines.iter().take(LINES_SHOWN) {
                let caller = match file.enclosing(line) {
                    Some(def) => format!("in {}", def.name),
                    None => "at top level".to_string(),
                };
                match callers.iter_mut().find(|(name, _)| *name == caller) {
                    Some((_, at)) => at.push(line),
                    None => callers.push((caller, vec![line])),
                }
            }
            let groups: Vec<String> = callers
                .iter()
                .map(|(caller, at)| {
                    let at: Vec<String> = at.iter().map(u32::to_string).collect();
                    format!("{caller} ({})", at.join(", "))
                })
                .collect();
            let more = if lines.len() > LINES_SHOWN {
                format!(", and {} more lines", lines.len() - LINES_SHOWN)
            } else {
                String::new()
            };
            out.push_str(&format!("  {}: {}{more}\n", file.path, groups.join(", ")));
        }
        if used_in.len() > FILES_SHOWN {
            out.push_str(&format!(
                "  and {} more files\n",
                used_in.len() - FILES_SHOWN
            ));
        }
        out
    }

    fn index_of(&self, path: &str) -> Option<usize> {
        let path = path.replace('\\', "/");
        let path = path.trim_start_matches("./");
        if let Some(i) = self.files.iter().position(|file| file.path == path) {
            return Some(i);
        }
        // on a file system that ignores case, so may the person
        if cfg!(any(windows, target_os = "macos")) {
            let lower = path.to_lowercase();
            return self
                .files
                .iter()
                .position(|file| file.path.to_lowercase() == lower);
        }
        None
    }

    /// What a file defines, which files it uses and which use it.
    pub fn describe_file(&self, path: &str, visible: impl Fn(&str) -> bool) -> String {
        let Some(i) = self.index_of(path) else {
            return not_mapped(path);
        };
        let file = &self.files[i];
        let mut out = format!(
            "{} ({}, {})\n",
            file.path,
            file.lang.name(),
            self.used_by_words(i)
        );
        if file.defs.is_empty() {
            out.push_str("\nDefines nothing the map reads.\n");
        } else {
            out.push_str("\nDefines:\n");
            for def in file.defs.iter().take(FILE_DEFS_SHOWN) {
                out.push_str(&format!("  {}: {}\n", def.line, def.text));
            }
            if file.defs.len() > FILE_DEFS_SHOWN {
                out.push_str(&format!(
                    "  and {} more\n",
                    file.defs.len() - FILE_DEFS_SHOWN
                ));
            }
        }
        let uses: Vec<usize> = self.uses[i].keys().copied().collect();
        out.push_str(&self.links("Uses", &self.by_rank(&uses), |j| &self.uses[i][&j]));
        let used_by: Vec<usize> = self.used_by[i].iter().copied().collect();
        out.push_str(&self.links("Used by", &self.by_rank(&used_by), |j| &self.uses[j][&i]));
        out.push_str(&self.history_of(&file.path, file.changes, visible));
        out
    }

    /// How often a file changed, and the files that change with it, that
    /// the agent may see.
    fn history_of(&self, path: &str, changes: u32, visible: impl Fn(&str) -> bool) -> String {
        let commits = self.history.commits;
        if commits == 0 {
            return String::new();
        }
        let mut out = format!("\nChanged in {changes} of the last {commits} commits.\n");
        let partners: Vec<&git::Partner> = self
            .history
            .partners
            .get(path)
            .map(|list| list.iter().filter(|p| visible(&p.path)).collect())
            .unwrap_or_default();
        if partners.is_empty() {
            out.push_str("Changes with: no file more often than chance.\n");
            return out;
        }
        out.push_str("Changes with:\n");
        for partner in partners {
            out.push_str(&format!(
                "  {}: {} times together\n",
                partner.path, partner.together
            ));
        }
        out
    }

    fn links<'a>(
        &'a self,
        title: &str,
        files: &[usize],
        names: impl Fn(usize) -> &'a BTreeSet<String>,
    ) -> String {
        if files.is_empty() {
            return format!("\n{title}: no other file.\n");
        }
        let mut out = format!("\n{title}:\n");
        for &j in files.iter().take(FILES_SHOWN) {
            let names = names(j);
            let shown: Vec<&str> = names.iter().take(NAMES_SHOWN).map(String::as_str).collect();
            let more = if names.len() > NAMES_SHOWN {
                format!(" and {} more", names.len() - NAMES_SHOWN)
            } else {
                String::new()
            };
            // imported, and none of the names it defines was matched in the
            // file that imports it
            let taken = if names.is_empty() {
                "imported".to_string()
            } else {
                shown.join(", ")
            };
            out.push_str(&format!("  {}: {taken}{more}\n", self.files[j].path));
        }
        if files.len() > FILES_SHOWN {
            out.push_str(&format!("  and {} more files\n", files.len() - FILES_SHOWN));
        }
        out
    }
}

/// How the overview picks a file's definitions, most wanted first: users by
/// strong links, reach, not a method, users by any link.
type DefKey = (usize, Reach, bool, usize);

/// Which other files can use a definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    File,
    Folder,
    All,
}

/// Where the language says so plainly. A Rust item without `pub` stays in
/// its file, and a Go name in lower case in its package, which is its
/// folder. A method is left open: what can call it depends on its type.
fn reach_of(lang: Lang, def: &Def) -> Reach {
    if def.kind == "method" {
        return Reach::All;
    }
    match lang {
        Lang::Rust if def.kind != "macro" && !def.text.starts_with("pub") => Reach::File,
        Lang::Go if !def.name.starts_with(|c: char| c.is_uppercase()) => Reach::Folder,
        _ => Reach::All,
    }
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Whether the files are a C or C++ header and the file of the same name
/// that defines what it declares: `store.h` and `store.c`.
fn one_unit(files: &[MapFile], defined_in: &[usize]) -> bool {
    let stem = |j: usize| {
        let name = files[j].path.rsplit('/').next().unwrap_or_default();
        name.rsplit_once('.').map_or(name, |(stem, _)| stem)
    };
    let header = |j: usize| {
        matches!(
            files[j].path.rsplit_once('.').map(|(_, ending)| ending),
            Some("h" | "hh" | "hpp" | "hxx")
        )
    };
    matches!(defined_in, [a, b] if stem(*a) == stem(*b) && header(*a) != header(*b))
}

/// The files whose names a file hands on with no name said: what it takes
/// whole, and what those take whole in turn, as a header that includes
/// another. The files of its own package are not among them: they are in
/// its reach, and it gives them to no one.
fn taken_whole(reaches: &[imports::Reach], i: usize) -> BTreeSet<usize> {
    let mut taken: BTreeSet<usize> = BTreeSet::new();
    let mut at: Vec<usize> = reaches[i].open.files.iter().copied().collect();
    for _ in 0..HANDED_STEPS {
        let mut next = Vec::new();
        for j in at {
            if j == i || taken.len() >= MOST_TAKEN || !taken.insert(j) {
                continue;
            }
            next.extend(reaches[j].open.files.iter().copied());
        }
        if next.is_empty() {
            break;
        }
        at = next;
    }
    taken
}

/// Which of the files that define a name an import means, and whether
/// the files it leads to account for the name at all. `from` is where the
/// import leads: a file there that defines the name, or the file that one
/// has it from in turn (`pub use`, `export .. from`, an `__init__`). Where
/// it leads to a whole package, the files of that package that define the
/// name: `definers` is every file that does.
#[allow(clippy::too_many_arguments)]
fn handed_on(
    name: &str,
    from: &imports::Sources,
    plain: &[usize],
    definers: &[Definer],
    plain_names: &[HashSet<&str>],
    reaches: &[imports::Reach],
    taken: &[BTreeSet<usize>],
    sets_of: &[Vec<usize>],
) -> (Vec<usize>, bool) {
    let mut seen: HashSet<usize> = HashSet::new();
    let mut meant: Vec<usize> = Vec::new();
    let mut accounted = false;
    // asked of the files that define the name, which are few, and not of
    // the package's files: in a package of thousands, each file asking each
    // other for each name it uses took minutes
    if !from.sets.is_empty() {
        for definer in definers.iter().filter(|definer| definer.plain) {
            if sets_of[definer.file]
                .iter()
                .any(|set| from.sets.contains(set))
            {
                meant.push(definer.file);
                accounted = true;
            }
        }
    }
    let mut at: Vec<usize> = from.files.iter().copied().collect();
    for _ in 0..=HANDED_STEPS {
        let mut next = Vec::new();
        for j in at {
            if !seen.insert(j) {
                continue;
            }
            // an import is proof: the file may keep the name from all
            // others, and still give it to the module that asks for it
            if plain_names[j].contains(name) {
                meant.push(j);
                accounted = true;
                continue;
            }
            if let Some(more) = reaches[j].named.get(name) {
                accounted = true;
                next.extend(more.files.iter().copied());
            }
            // handed on with all the rest: `pub use x::*`
            meant.extend(plain.iter().copied().filter(|k| taken[j].contains(k)));
        }
        if next.is_empty() {
            break;
        }
        at = next;
    }
    meant.sort_unstable();
    meant.dedup();
    (meant, accounted)
}

/// Why a path named is not a file of the map.
pub(crate) fn not_mapped(path: &str) -> String {
    match Lang::of(Path::new(path)) {
        None => format!("{path} is not in a language the map reads: {LANGUAGES}."),
        Some(_) => format!(
            "{path} is not in the map: it does not exist, is ignored by .gitignore, or is over {} KB.",
            MAX_FILE_BYTES / 1024
        ),
    }
}

/// Read the files at `which`, on several threads.
fn read_all(found: &[Found], which: &[usize]) -> Vec<(usize, Tags)> {
    if which.is_empty() {
        return Vec::new();
    }
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .min(8)
        .min(which.len());
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(which.len()));
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut context = TagsContext::new();
                while let Some(&i) = which.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let file = &found[i];
                    // one that cannot be read now is kept as empty until it changes
                    let tags = fs::read(&file.path)
                        .map(|source| tags_with(&mut context, file.lang, &source))
                        .unwrap_or_default();
                    done.lock().expect("topo lock poisoned").push((i, tags));
                }
            });
        }
    });
    done.into_inner().expect("topo lock poisoned")
}

/// Rank by links, as pages are: a file used by files that are themselves
/// used much ranks high. `start` is where a reader is likely to begin.
fn page_rank(edges: &[BTreeMap<usize, f64>], start: &[f64]) -> Vec<f64> {
    const DAMPING: f64 = 0.85;
    const ROUNDS: usize = 60;
    let n = edges.len();
    if n == 0 {
        return Vec::new();
    }
    let total: f64 = start.iter().sum();
    let start: Vec<f64> = start.iter().map(|w| w / total).collect();
    // the links laid out flat, file after file, in the order the trees hold
    // them, so every sum is made in the same order as before. walked sixty
    // times as trees, they took most of a large project's map time
    let mut row = Vec::with_capacity(n + 1);
    let (mut to, mut weights) = (Vec::new(), Vec::new());
    row.push(0);
    for links in edges {
        for (&j, &weight) in links {
            to.push(j);
            weights.push(weight);
        }
        row.push(to.len());
    }
    let out: Vec<f64> = (0..n)
        .map(|i| weights[row[i]..row[i + 1]].iter().sum())
        .collect();
    let mut rank = start.clone();
    for _ in 0..ROUNDS {
        let mut next = vec![0.0; n];
        // a file that uses nothing hands its rank back to where readers begin
        let mut dangling = 0.0;
        for i in 0..n {
            if out[i] > 0.0 {
                for k in row[i]..row[i + 1] {
                    next[to[k]] += DAMPING * rank[i] * weights[k] / out[i];
                }
            } else {
                dangling += rank[i];
            }
        }
        for (j, value) in next.iter_mut().enumerate() {
            *value += ((1.0 - DAMPING) + DAMPING * dangling) * start[j];
        }
        rank = next;
    }
    rank
}

/// The `topo` tool.
pub struct Topo;

impl Tool for Topo {
    fn name(&self) -> &str {
        "topo"
    }
    fn description(&self) -> &str {
        "A map of the code, read from its syntax. With no arguments: the files the rest of the code uses most, each with its main definitions, files changed in the last day ranked higher. With `name`: where that function, type or class is defined and which files use it, by line. With `file`: what the file defines, which files it uses and which use it. Reads Rust, Python, JavaScript, TypeScript, Go, Java, C, C++, C#, Ruby and PHP. A link is an import where the file has one, and where it has none a name only one file defines. Types are not worked out, so a method called on a value links nothing."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "A function, type, class or other name: where it is defined and which files use it."},
                "file": {"type": "string", "description": "A file, relative to the workspace root: what it defines, which files it uses and which use it."},
                "limit": {"type": "integer", "minimum": 1, "description": "How many files the overview shows. Defaults to 25."}
            }
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let (name, file) = (text("name"), text("file"));
        if name.is_some() && file.is_some() {
            bail!("give `name` or `file`, not both");
        }
        // a hidden file is refused by name, as `read_file` refuses it
        let file = match file {
            Some(rel) => Some(rel_display(ctx, &resolve_read(ctx, rel)?)),
            None => None,
        };
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_LIMIT, |n| n.clamp(1, 500) as usize);
        let map = Map::build(ctx)?;
        Ok(match (name, file) {
            (Some(name), _) => map.find(name),
            (None, Some(path)) => map.describe_file(&path, |rel| visible(ctx, rel)),
            (None, None) => map.overview(limit),
        })
    }
}
