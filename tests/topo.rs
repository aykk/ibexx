//! Topo, the map of the code: what it reads from each language, how it
//! ranks and links files, what it keeps out, and its cache.

use ibexx::effects::Effect;
use ibexx::tools::{PathRules, Registry, Tool, ToolCtx};
use ibexx::topo::{tags, Lang, Map, Topo};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(
        &Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home"),
        ws,
    )
    .join("store")
}

fn places() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    (dir, ws)
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A context with no Ibexx folder of the person's own, unless a test sets one.
fn ctx(ws: &Path) -> ToolCtx {
    let mut ctx = ToolCtx::new(ws);
    ctx.home = None;
    ctx
}

fn topo(ctx: &ToolCtx, args: Value) -> Result<String, String> {
    Topo.run(ctx, &args).map_err(|error| format!("{error:#}"))
}

fn age(path: &Path, days: u64) {
    let then = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(then)
        .unwrap();
}

#[test]
fn the_query_of_every_language_builds() {
    for lang in Lang::ALL {
        assert!(lang.build().is_ok(), "{lang:?}: {:?}", lang.build().err());
    }
}

#[test]
fn each_language_gives_its_definitions_and_uses() {
    // file name, source, a name it defines, a name it uses
    let cases = [
        (
            "a.rs",
            "pub struct Store {}\npub fn open() -> Store { helper() }\n",
            "open",
            "helper",
        ),
        (
            "a.rs",
            "pub fn open(s: &Store) {}\n",
            "open",
            "Store",
        ),
        (
            "a.py",
            "class Store:\n    def open(self):\n        return helper()\n",
            "Store",
            "helper",
        ),
        (
            "a.py",
            "from shop.store import Store\n\ndef open():\n    pass\n",
            "open",
            "Store",
        ),
        (
            "a.js",
            "import { helper } from './h';\nexport function open() { return helper(); }\n",
            "open",
            "helper",
        ),
        (
            "a.ts",
            "export interface Shape { area(): number }\nexport function open(s: Store): Shape { return helper(); }\n",
            "Shape",
            "Store",
        ),
        (
            "a.tsx",
            "export function View() { return <div>{helper()}</div>; }\n",
            "View",
            "helper",
        ),
        (
            "a.go",
            "package main\n\ntype Store struct{}\n\nfunc Open() Store { return helper() }\n",
            "Open",
            "helper",
        ),
        (
            "A.java",
            "class Store { void open() { Other x = new Other(); helper(); } }\n",
            "Store",
            "Other",
        ),
        (
            "a.c",
            "struct store { int x; };\nint open(void) { return helper(); }\n",
            "open",
            "helper",
        ),
        (
            "a.cpp",
            "class Store {};\nint open() { return helper(); }\n",
            "Store",
            "helper",
        ),
        (
            "A.cs",
            "class Store { void Open() { Helper(); } }\n",
            "Open",
            "Helper",
        ),
        (
            "a.rb",
            "class Store\n  def open\n    helper\n  end\nend\n",
            "Store",
            "helper",
        ),
        (
            "a.php",
            "<?php\nclass Store { function open() { return helper(); } }\n",
            "Store",
            "helper",
        ),
        (
            "a.php",
            "<?php\nfunction open() { return new Other(); }\n",
            "open",
            "Other",
        ),
    ];
    for (name, source, defines, uses) in cases {
        let lang = Lang::of(Path::new(name)).unwrap();
        let found = tags(lang, source.as_bytes());
        assert!(
            found.defs.iter().any(|def| def.name == defines),
            "{name}: `{defines}` not defined in {found:?}"
        );
        assert!(
            found.refs.contains_key(uses) || found.methods.contains_key(uses),
            "{name}: `{uses}` not used in {found:?}"
        );
    }
}

#[test]
fn a_definition_keeps_its_line_and_text() {
    let found = tags(
        Lang::Rust,
        b"// top\n\npub fn open(path: &str) -> u32 {\n    1\n}\n",
    );
    let open = found.defs.iter().find(|def| def.name == "open").unwrap();
    assert_eq!(open.line, 3);
    assert_eq!(open.text, "pub fn open(path: &str) -> u32 {");
    assert_eq!(open.kind, "function");
}

#[test]
fn a_python_function_in_a_class_is_a_method() {
    let found = tags(
        Lang::Python,
        b"class A:\n    def go(self):\n        pass\n\ndef run():\n    pass\n",
    );
    let kind = |name: &str| {
        found
            .defs
            .iter()
            .find(|def| def.name == name)
            .unwrap()
            .kind
            .clone()
    };
    assert_eq!(kind("go"), "method");
    assert_eq!(kind("run"), "function");
}

#[test]
fn the_map_kept_between_calls_is_made_again_when_a_file_changes() {
    let (_guard, ws) = places();
    write(&ws, "src/zcore.rs", "pub fn shared_helper() {}\n");
    write(&ws, "src/a.rs", "pub fn a() { shared_helper(); }\n");
    // one map is kept, and other tests running beside this one make theirs:
    // two calls in a row with none between them get the same one
    let kept = (0..50).any(|_| {
        let first = Map::build(&ctx(&ws)).unwrap();
        let again = Map::build(&ctx(&ws)).unwrap();
        std::sync::Arc::ptr_eq(&first, &again)
    });
    assert!(kept, "nothing changed, so it is kept");
    // a file changes, and one is added: the map that comes next says so
    write(
        &ws,
        "src/a.rs",
        "pub fn a() { shared_helper(); renamed(); }\n",
    );
    write(&ws, "src/b.rs", "pub fn renamed() {}\n");
    let after = Map::build(&ctx(&ws)).unwrap();
    assert!(
        after.find("renamed").contains("src/b.rs"),
        "{}",
        after.find("renamed")
    );
    assert_eq!(after.len(), 3);
    // a path hidden from the agent makes another map, not the kept one
    let rules = PathRules::new(&ws, &["src/b.rs".to_string()], &[]).unwrap();
    let hidden = Map::build(&ctx(&ws).with_rules(rules)).unwrap();
    assert_eq!(hidden.len(), 2);
}

#[test]
fn the_file_the_others_use_ranks_first() {
    let (_guard, ws) = places();
    write(&ws, "src/zcore.rs", "pub fn shared_helper() {}\n");
    write(&ws, "src/a.rs", "pub fn a() { shared_helper(); }\n");
    write(&ws, "src/b.rs", "pub fn b() { shared_helper(); }\n");
    write(&ws, "src/alone.rs", "pub fn lonely() {}\n");
    let map = Map::build(&ctx(&ws)).unwrap();
    assert_eq!(map.ranked()[0], "src/zcore.rs", "{:?}", map.ranked());
    let overview = map.overview(10);
    assert!(
        overview.contains("src/zcore.rs (used by 2 files)\n  1: pub fn shared_helper() {}"),
        "{overview}"
    );
    assert!(
        overview.starts_with("4 files mapped: Rust 4."),
        "{overview}"
    );
}

#[test]
fn a_file_changed_lately_ranks_above_an_equal_one() {
    let (_guard, ws) = places();
    write(&ws, "src/core1.rs", "pub fn one() {}\n");
    write(&ws, "src/core2.rs", "pub fn two() {}\n");
    write(&ws, "src/user.rs", "pub fn go() { one(); two(); }\n");
    write(&ws, "src/other.rs", "pub fn other() {}\n");
    for old in ["src/core1.rs", "src/user.rs", "src/other.rs"] {
        age(&ws.join(old), 3);
    }
    let map = Map::build(&ctx(&ws)).unwrap();
    let ranked = map.ranked();
    let at = |path: &str| ranked.iter().position(|p| *p == path).unwrap();
    assert!(at("src/core2.rs") < at("src/core1.rs"), "{ranked:?}");
    assert!(
        map.overview(10)
            .contains("src/core2.rs (used by 1 file, changed in the last day)"),
        "{}",
        map.overview(10)
    );
}

#[test]
fn when_most_files_just_changed_none_counts_as_recent() {
    let (_guard, ws) = places();
    write(&ws, "src/core1.rs", "pub fn one() {}\n");
    write(&ws, "src/core2.rs", "pub fn two() {}\n");
    write(&ws, "src/user.rs", "pub fn go() { one(); two(); }\n");
    let overview = Map::build(&ctx(&ws)).unwrap().overview(10);
    assert!(!overview.contains("changed in the last day)"), "{overview}");
}

#[test]
fn a_name_shows_where_it_is_defined_and_used() {
    let (_guard, ws) = places();
    write(
        &ws,
        "src/store.rs",
        "pub struct Store {}\n\npub fn open() -> Store { Store {} }\n",
    );
    write(
        &ws,
        "src/main.rs",
        "fn main() {\n    let s: Store = open();\n}\n",
    );
    let ctx = ctx(&ws);
    let found = topo(&ctx, json!({"name": "Store"})).unwrap();
    assert!(
        found.contains("`Store` is defined in:\n  src/store.rs:1: pub struct Store {} (class)"),
        "{found}"
    );
    assert!(found.contains("Used in 2 files:"), "{found}");
    assert!(found.contains("src/main.rs: in main (2)"), "{found}");
    // a path to it finds it by its last part
    let pathed = topo(&ctx, json!({"name": "store::open"})).unwrap();
    assert!(
        pathed.contains("src/store.rs:3: pub fn open() -> Store"),
        "{pathed}"
    );
    let missing = topo(&ctx, json!({"name": "Stor"})).unwrap();
    assert!(
        missing.contains("Names defined here that contain it: Store"),
        "{missing}"
    );
}

#[test]
fn a_file_shows_what_it_uses_and_what_uses_it() {
    let (_guard, ws) = places();
    write(&ws, "src/store.rs", "pub struct Store {}\n");
    write(&ws, "src/shop.rs", "pub fn sell(s: Store) {}\n");
    write(&ws, "src/main.rs", "fn main() { sell(make()); }\n");
    let shop = topo(&ctx(&ws), json!({"file": "src/shop.rs"})).unwrap();
    assert!(
        shop.starts_with("src/shop.rs (Rust, used by 1 file)"),
        "{shop}"
    );
    assert!(
        shop.contains("Defines:\n  1: pub fn sell(s: Store) {}"),
        "{shop}"
    );
    assert!(shop.contains("Uses:\n  src/store.rs: Store"), "{shop}");
    assert!(shop.contains("Used by:\n  src/main.rs: sell"), "{shop}");
    let both = topo(&ctx(&ws), json!({"name": "Store", "file": "src/shop.rs"}));
    assert!(both.is_err());
}

#[test]
fn a_private_rust_item_is_used_by_no_other_file() {
    let (_guard, ws) = places();
    write(&ws, "tests/a.rs", "fn write(text: &str) {}\n");
    write(
        &ws,
        "src/b.rs",
        "pub fn save() { std::fs::write(\"x\", \"y\"); }\n",
    );
    let a = topo(&ctx(&ws), json!({"file": "tests/a.rs"})).unwrap();
    assert!(a.contains("Used by: no other file."), "{a}");
}

#[test]
fn a_go_name_in_lower_case_is_used_only_in_its_folder() {
    let (_guard, ws) = places();
    write(&ws, "pkg/a.go", "package pkg\n\nfunc helper() {}\n");
    write(&ws, "pkg/b.go", "package pkg\n\nfunc Run() { helper() }\n");
    write(
        &ws,
        "other/c.go",
        "package other\n\nfunc Go() { helper() }\n",
    );
    let a = topo(&ctx(&ws), json!({"file": "pkg/a.go"})).unwrap();
    assert!(a.contains("Used by:\n  pkg/b.go: helper\n"), "{a}");
    assert!(!a.contains("other/c.go"), "{a}");
}

#[test]
fn a_method_called_on_a_value_does_not_link_to_a_function() {
    let (_guard, ws) = places();
    write(&ws, "src/finder.rs", "pub fn find() {}\n");
    write(
        &ws,
        "src/user.rs",
        "pub fn go(v: Vec<u8>) { v.iter().find(|x| true); }\n",
    );
    let finder = topo(&ctx(&ws), json!({"file": "src/finder.rs"})).unwrap();
    assert!(finder.contains("Used by: no other file."), "{finder}");
}

#[test]
fn a_dotted_call_links_only_through_an_imported_module() {
    let (_guard, ws) = places();
    write(
        &ws,
        "util.py",
        "def join(parts):\n    pass\n\ndef helper():\n    pass\n",
    );
    write(&ws, "a.py", "import util\n\ndef go():\n    util.helper()\n");
    write(
        &ws,
        "b.py",
        "def go(path):\n    return \",\".join([path])\n",
    );
    write(
        &ws,
        "c.py",
        "import pkg.util as u\n\ndef go():\n    u.helper()\n",
    );
    let util = topo(&ctx(&ws), json!({"file": "util.py"})).unwrap();
    assert!(util.contains("Used by:\n"), "{util}");
    assert!(util.contains("  a.py: helper\n"), "{util}");
    assert!(util.contains("  c.py: helper\n"), "{util}");
    assert!(!util.contains("b.py"), "{util}");

    write(
        &ws,
        "web/m.ts",
        "export function map() {}\nexport function run() {}\n",
    );
    write(&ws, "web/a.ts", "import * as m from './m';\nm.run();\n");
    write(&ws, "web/b.ts", "[1].map((x) => x);\n");
    let m = topo(&ctx(&ws), json!({"file": "web/m.ts"})).unwrap();
    assert!(m.contains("  web/a.ts: run\n"), "{m}");
    assert!(!m.contains("web/b.ts"), "{m}");
}

#[test]
fn a_file_that_defines_a_name_uses_its_own() {
    let (_guard, ws) = places();
    write(
        &ws,
        "tests/one.rs",
        "pub fn text() {}\nfn go() { text(); }\n",
    );
    write(
        &ws,
        "tests/two.rs",
        "pub fn text() {}\nfn go() { text(); }\n",
    );
    let one = topo(&ctx(&ws), json!({"file": "tests/one.rs"})).unwrap();
    assert!(one.contains("Used by: no other file."), "{one}");
}

#[test]
fn a_name_links_files_of_one_language_only() {
    let (_guard, ws) = places();
    write(&ws, "web/format.ts", "export function format() {}\n");
    write(&ws, "src/main.rs", "fn main() { format!(\"x\"); }\n");
    let web = topo(&ctx(&ws), json!({"file": "web/format.ts"})).unwrap();
    assert!(web.contains("Used by: no other file."), "{web}");
}

#[test]
fn a_hidden_path_is_left_out_of_the_map_and_its_cache() {
    let (_guard, ws) = places();
    write(
        &ws,
        "holdout/secret.rs",
        "pub fn held_out_answer() -> u32 { 42 }\n",
    );
    write(&ws, "src/main.rs", "fn main() { held_out_answer(); }\n");
    // mapped once in the open, so the cache holds the hidden file
    let open = topo(&ctx(&ws), json!({"name": "held_out_answer"})).unwrap();
    assert!(open.contains("holdout/secret.rs:1"), "{open}");

    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    let hidden = ctx(&ws).with_rules(rules);
    for args in [
        json!({}),
        json!({"name": "held_out_answer"}),
        json!({"file": "src/main.rs"}),
    ] {
        let out = topo(&hidden, args.clone()).unwrap();
        assert!(!out.contains("holdout"), "{args}: {out}");
        assert!(!out.contains("42"), "{args}: {out}");
    }
    let refused = topo(&hidden, json!({"file": "holdout/secret.rs"})).unwrap_err();
    assert!(refused.contains("hidden"), "{refused}");
    let cache = fs::read_to_string(ws.join(".ibexx/topo/cache.json")).unwrap();
    assert!(!cache.contains("holdout"), "{cache}");
}

#[test]
fn the_store_gits_folder_ignored_files_and_the_persons_folder_are_not_mapped() {
    let (_guard, ws) = places();
    write(&ws, "src/main.rs", "fn main() {}\n");
    write(&ws, ".ibexx/planted.rs", "pub fn in_store() {}\n");
    write(&ws, ".git/hooks/x.py", "def in_git(): pass\n");
    write(&ws, ".gitignore", "target/\n");
    write(&ws, "target/gen.rs", "pub fn generated() {}\n");
    write(&ws, "mine/own.rs", "pub fn in_home() {}\n");
    write(&ws, "app.min.js", "function minified(){}\n");
    let mut ctx = ctx(&ws);
    ctx.home = Some(ws.join("mine"));
    let map = Map::build(&ctx).unwrap();
    assert_eq!(map.ranked(), vec!["src/main.rs"]);
}

#[test]
fn the_cache_is_reused_until_a_file_changes() {
    let (_guard, ws) = places();
    write(&ws, "src/lib.rs", "pub fn first() {}\n");
    let ctx = ctx(&ws);
    Map::build(&ctx).unwrap();
    let path = ws.join(".ibexx/topo/cache.json");
    let plant = |cache: &mut Value| {
        cache["files"]["src/lib.rs"]["defs"][0]["name"] = json!("planted");
    };
    let mut cache: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    plant(&mut cache);
    fs::write(&path, cache.to_string()).unwrap();
    // read from the cache, not the file: the planted name is there
    let reused = topo(&ctx, json!({"name": "planted"})).unwrap();
    assert!(reused.contains("src/lib.rs:1"), "{reused}");

    // a cache made with other queries is read again from the files
    let mut cache: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    cache["queries"] = json!("other");
    fs::write(&path, cache.to_string()).unwrap();
    let fresh = topo(&ctx, json!({"name": "planted"})).unwrap();
    assert!(!fresh.contains("src/lib.rs:1"), "{fresh}");

    // and a changed file is read again
    let mut cache: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    plant(&mut cache);
    fs::write(&path, cache.to_string()).unwrap();
    write(&ws, "src/lib.rs", "pub fn first() {}\npub fn second() {}\n");
    let changed = topo(&ctx, json!({"name": "planted"})).unwrap();
    assert!(!changed.contains("src/lib.rs:1"), "{changed}");
    assert!(topo(&ctx, json!({"name": "second"}))
        .unwrap()
        .contains("src/lib.rs:2"));
}

#[test]
fn an_unreadable_cache_is_built_again() {
    let (_guard, ws) = places();
    write(&ws, "src/lib.rs", "pub fn first() {}\n");
    write(&ws, ".ibexx/topo/cache.json", "{ not json");
    let found = topo(&ctx(&ws), json!({"name": "first"})).unwrap();
    assert!(found.contains("src/lib.rs:1"), "{found}");
}

#[test]
fn no_source_files_says_so() {
    let (_guard, ws) = places();
    write(&ws, "notes.md", "# notes\n");
    let out = topo(&ctx(&ws), json!({})).unwrap();
    assert!(out.starts_with("No source files were found here"), "{out}");
}

#[test]
fn a_definition_knows_where_it_ends() {
    let found = tags(
        Lang::Rust,
        b"pub fn open() {\n    let a = 1;\n    a\n}\n\npub struct S;\n",
    );
    let end = |name: &str| found.defs.iter().find(|def| def.name == name).unwrap().end;
    assert_eq!(end("open"), 4);
    assert_eq!(end("S"), 6);
    let found = tags(
        Lang::Python,
        b"class A:\n    def go(self):\n        return 1\n\nx = 2\n",
    );
    let end = |name: &str| found.defs.iter().find(|def| def.name == name).unwrap().end;
    assert_eq!(end("A"), 3);
    assert_eq!(end("go"), 3);
}

#[test]
fn a_name_shows_who_calls_it() {
    let (_guard, ws) = places();
    write(&ws, "src/store.rs", "pub fn open() {}\n");
    write(
        &ws,
        "src/main.rs",
        "fn setup() {\n    open();\n}\n\nfn run() {\n    open();\n    open();\n}\n",
    );
    write(&ws, "app.py", "x = 1\n");
    let found = topo(&ctx(&ws), json!({"name": "open"})).unwrap();
    assert!(
        found.contains("  src/main.rs: in setup (2), in run (6, 7)\n"),
        "{found}"
    );
}

#[test]
fn a_file_counts_what_depends_on_it_through_others() {
    let (_guard, ws) = places();
    write(&ws, "src/a.rs", "pub fn base() {}\n");
    write(&ws, "src/b.rs", "pub fn middle() { base(); }\n");
    write(&ws, "src/c.rs", "pub fn top() { middle(); }\n");
    let a = topo(&ctx(&ws), json!({"file": "src/a.rs"})).unwrap();
    assert!(
        a.starts_with("src/a.rs (Rust, used by 1 file, 2 in all)"),
        "{a}"
    );
    let b = topo(&ctx(&ws), json!({"file": "src/b.rs"})).unwrap();
    assert!(b.starts_with("src/b.rs (Rust, used by 1 file)"), "{b}");
}

#[test]
fn the_git_log_is_read_with_renames_and_without_large_commits() {
    use ibexx::topo::git::parse;
    // newest commit first, as `git log` prints
    let mut log = String::new();
    log.push_str("\x1e\n\nM\tsrc/new.rs\nM\tsrc/user.rs\n");
    log.push_str("\x1e\n\nR100\tsrc/old.rs\tsrc/new.rs\nM\tsrc/user.rs\n");
    log.push_str("\x1e\n\nM\tsrc/old.rs\nM\tsrc/user.rs\n");
    log.push_str("\x1e\n\nM\tdocs/a.md\n");
    log.push_str("\x1e\n\nM\tdocs/b.md\n");
    // a commit of 60 files says nothing about any pair in it
    log.push('\x1e');
    log.push_str("\n\n");
    for i in 0..60 {
        log.push_str(&format!("M\tgen/{i}.rs\n"));
    }
    log.push_str("M\tsrc/user.rs\n");
    let history = parse(&log);
    assert_eq!(history.commits, 5);
    // the old name's change counts for the new name
    assert_eq!(history.changes["src/new.rs"], 3);
    assert!(!history.changes.contains_key("src/old.rs"));
    assert_eq!(history.changes["src/user.rs"], 3);
    let partners = &history.partners["src/new.rs"];
    assert_eq!(partners[0].path, "src/user.rs");
    assert_eq!(partners[0].together, 3);
    assert!(!history.changes.contains_key("gen/0.rs"));
}

fn git(ws: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(ws)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_file_shows_how_often_it_changed_and_what_changes_with_it() {
    let (_guard, ws) = places();
    git(&ws, &["init", "-q"]);
    write(&ws, "src/a.rs", "pub fn a() {}\n");
    write(&ws, "src/b.rs", "pub fn b() {}\n");
    write(&ws, "src/c.rs", "pub fn c() {}\n");
    write(&ws, "holdout/h.rs", "pub fn h() {}\n");
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "start"]);
    for round in 0..3 {
        write(&ws, "src/a.rs", &format!("pub fn a() {{}}\n// {round}\n"));
        write(&ws, "src/b.rs", &format!("pub fn b() {{}}\n// {round}\n"));
        write(
            &ws,
            "holdout/h.rs",
            &format!("pub fn h() {{}}\n// {round}\n"),
        );
        git(&ws, &["commit", "-qam", "a and b"]);
        write(&ws, "src/c.rs", &format!("pub fn c() {{}}\n// {round}\n"));
        git(&ws, &["commit", "-qam", "c alone"]);
    }
    let a = topo(&ctx(&ws), json!({"file": "src/a.rs"})).unwrap();
    assert!(a.contains("Changed in 4 of the last 7 commits."), "{a}");
    assert!(
        a.contains(
            "Changes with:\n  holdout/h.rs: 4 times together\n  src/b.rs: 4 times together\n"
        ),
        "{a}"
    );
    assert!(!a.contains("src/c.rs"), "{a}");

    // a file hidden from the agent is not named, though git names it
    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    let hidden = topo(&ctx(&ws).with_rules(rules), json!({"file": "src/a.rs"})).unwrap();
    assert!(
        hidden.contains("Changes with:\n  src/b.rs: 4 times together\n"),
        "{hidden}"
    );
    assert!(!hidden.contains("holdout"), "{hidden}");
}

#[test]
fn outside_a_repository_there_is_no_history() {
    let (_guard, ws) = places();
    write(&ws, "src/a.rs", "pub fn a() {}\n");
    let a = topo(&ctx(&ws), json!({"file": "src/a.rs"})).unwrap();
    assert!(!a.contains("Changed in"), "{a}");
}

#[test]
fn the_tool_only_reads_and_is_off_unless_asked_for() {
    assert_eq!(Topo.effect(&json!({})), Effect::Read);
    let builtin = Registry::builtin();
    let mut with = Registry::builtin();
    ibexx::topo::register(&mut with);
    for name in ["topo", "topo_impact", "topo_analyze", "topo_query"] {
        assert!(builtin.get(name).is_none(), "{name} is on by default");
        let tool = with.get(name).unwrap();
        assert_eq!(tool.effect(&json!({})), Effect::Read, "{name}");
    }
}

#[test]
fn the_prompt_map_is_short_ranked_and_keeps_out_of_hidden_paths() {
    use ibexx::topo::prompt_map;
    let (_guard, ws) = places();
    assert_eq!(prompt_map(&ctx(&ws)), "", "no source, no map");
    chain(&ws);
    write(
        &ws,
        "holdout/secret.rs",
        "pub fn held_out_answer() { base(); }\n",
    );
    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    let map = prompt_map(&ctx(&ws).with_rules(rules));
    assert!(map.starts_with("\n\n## Code map\n"), "{map}");
    assert!(
        map.ends_with("src/a.rs (used by 1 file, 2 in all): base:1\nsrc/b.rs (used by 1 file): middle:1\nsrc/c.rs (used by no other file): top:1\n"),
        "{map}"
    );
    assert!(!map.contains("holdout"), "{map}");
    // many files: it stops at its length and says how many more there are
    for i in 0..400 {
        write(
            &ws,
            &format!("src/many/f{i}.rs"),
            &format!("pub fn function_number_{i}() {{}}\n"),
        );
    }
    let long = prompt_map(&ctx(&ws));
    assert!(long.len() < 4_500, "{}", long.len());
    assert!(long.contains(" more files\n"), "{long}");
}

#[test]
fn a_note_says_where_what_a_message_names_is_defined_used_and_what_changes_with_it() {
    use ibexx::topo::{note_for, NOTE_HEAD, PROMPT_WAIT};
    let (_guard, ws) = places();
    write(
        &ws,
        "src/auth/session.rs",
        "pub struct SessionManager {}\npub fn refresh_token() {}\n",
    );
    write(
        &ws,
        "src/api/login.rs",
        "pub fn login() { let m: SessionManager; refresh_token(); }\n",
    );
    write(
        &ws,
        "src/api/logout.rs",
        "pub fn logout() { let m: SessionManager; }\n",
    );
    write(&ws, "src/render.rs", "pub fn new() {}\npub fn draw() {}\n");
    let ctx = ctx(&ws);
    // what the note says is tested here, not how soon: maps are made one at
    // a time in this program, and with the other tests making theirs the
    // three seconds a real message waits ran out once
    let note = |text: &str| note_for(&ctx, text, PROMPT_WAIT * 20);

    // a name written as code, a name that looks like one, and a path
    let said = note("`refresh_token` breaks; SessionManager too. See src/api/login.rs:1.").unwrap();
    assert!(said.starts_with(NOTE_HEAD), "{said}");
    assert!(
        said.contains(
            "`refresh_token`: src/auth/session.rs:2 (function); used in 1 file: src/api/login.rs"
        ),
        "{said}"
    );
    assert!(
        said.contains("`SessionManager`: src/auth/session.rs:1 (")
            && said.contains("; used in 2 files: src/api/login.rs, src/api/logout.rs"),
        "{said}"
    );
    assert!(
        said.contains("\nsrc/api/login.rs: used by no other file; defines login:1"),
        "{said}"
    );
    // a qualified name, a call, and the end of a path
    let said = note("auth::session::refresh_token() and api/logout.rs").unwrap();
    assert!(
        said.contains("`refresh_token`: src/auth/session.rs:2"),
        "{said}"
    );
    assert!(said.contains("\nsrc/api/logout.rs: "), "{said}");
    // a plain word that is one file's name
    let said = note("the render step is slow").unwrap();
    assert!(
        said.contains("src/render.rs: used by no other file; defines new:1, draw:2"),
        "{said}"
    );
    // plain words that happen to be names are not taken for code, and nothing named is no note
    assert_eq!(note("please draw something new"), None);
    assert_eq!(note("Thanks, that is all."), None);
    // a name kept to its own file: what calls it there
    write(
        &ws,
        "src/pool.rs",
        "fn take_slot() {}\npub fn acquire() { take_slot(); }\npub fn warm() { take_slot(); }\n",
    );
    let said = note("`take_slot` deadlocks").unwrap();
    assert!(
        said.contains(
            "`take_slot`: src/pool.rs:1 (function); used only in its own file, by acquire, warm"
        ),
        "{said}"
    );
    // a path kept out of reach: no note at all
    let rules = PathRules::new(&ws, &["src/auth".to_string()], &[]).unwrap();
    assert_eq!(
        note_for(
            &ctx.clone().with_rules(rules),
            "`refresh_token`",
            PROMPT_WAIT
        ),
        None
    );
}

#[test]
fn a_note_keeps_to_its_length_and_leaves_out_a_name_too_many_files_define() {
    use ibexx::topo::{note_for, PROMPT_WAIT};
    let (_guard, ws) = places();
    let mut asked = String::new();
    for i in 0..30 {
        write(
            &ws,
            &format!("src/part{i}.rs"),
            &format!("pub fn handler_number_{i}() {{}}\npub fn shared_name() {{}}\n"),
        );
        asked.push_str(&format!("handler_number_{i} "));
    }
    let said = note_for(&ctx(&ws), &format!("{asked} and shared_name"), PROMPT_WAIT).unwrap();
    assert!(said.len() < 2_200, "{}", said.len());
    // six names at the most, the first ones mentioned
    assert_eq!(said.matches("`handler_number_").count(), 6, "{said}");
    assert!(said.contains("`handler_number_0`"), "{said}");
    // thirty files define it: a line on it would say nothing
    assert!(!said.contains("`shared_name`"), "{said}");
}

#[test]
fn an_agent_that_works_without_the_map_gets_no_line_of_a_map_another_agent_made() {
    use ibexx::agent::Agent;
    use ibexx::effects::Policy;
    use ibexx::eventlog::EventLog;
    use ibexx::model::{Role, ScriptedModel};
    let (guard, ws) = places();
    write(
        &ws,
        "src/core.rs",
        "pub fn shared(x: u32) -> u32 {\n    x + 1\n}\n",
    );
    write(&ws, "src/a.rs", "pub fn a() { shared(1); }\n");
    write(&ws, "src/b.rs", "pub fn b() { shared(2); }\n");
    // another agent of this program made a map of the folder, as a consult
    // helper does where nothing is said
    assert!(ibexx::topo::prompt_map(&ctx(&ws)).contains("src/core.rs"));
    let answered = |code_map: bool, old: &str, new: &str| -> String {
        let log = guard
            .path()
            .join(format!("log-{code_map}"))
            .join("events.jsonl");
        let steps = json!([
            {"tool_calls": [{"name": "edit_file", "args": {"path": "src/core.rs", "old": old, "new": new}}]},
            {"text": "Done."}
        ]);
        let agent = Agent {
            code_map,
            ..Agent::new(
                std::sync::Arc::new(ScriptedModel::from_json(&steps.to_string()).unwrap()),
                Registry::builtin(),
                Policy::allowing([Effect::Read, Effect::Write]),
                std::sync::Arc::new(EventLog::open(log).unwrap()),
                ctx(&ws),
            )
        };
        let mut messages = Vec::new();
        agent.start(&mut messages, "Change it.").unwrap();
        let said = messages.iter().find(|m| m.role == Role::Tool).unwrap();
        said.content.clone()
    };
    let said = answered(
        false,
        "pub fn shared(x: u32) -> u32 {",
        "pub fn shared(x: u64) -> u64 {",
    );
    assert!(!said.contains("Code map"), "{said}");
    // and the agent that has the map is told
    let said = answered(
        true,
        "pub fn shared(x: u64) -> u64 {",
        "pub fn shared(x: u64, y: u64) -> u64 {",
    );
    assert!(
        said.contains("Code map: this changed the line a definition stands on. `shared` is used in 2 other files: src/a.rs, src/b.rs."),
        "{said}"
    );
}

fn run(tool: &dyn Tool, ctx: &ToolCtx, args: Value) -> Result<String, String> {
    tool.run(ctx, &args).map_err(|error| format!("{error:#}"))
}

fn chain(ws: &Path) {
    write(ws, "src/a.rs", "pub fn base() {}\n");
    write(ws, "src/b.rs", "pub fn middle() { base(); }\n");
    write(ws, "src/c.rs", "pub fn top() { middle(); }\n");
}

#[test]
fn impact_shows_what_a_change_reaches_step_by_step() {
    use ibexx::topo::Impact;
    let (_guard, ws) = places();
    chain(&ws);
    let ctx = ctx(&ws);
    let radius = run(&Impact, &ctx, json!({"file": "src/a.rs"})).unwrap();
    assert!(
        radius.starts_with("src/a.rs (used by 1 file, 2 in all)"),
        "{radius}"
    );
    assert!(
        radius.contains("Uses it directly (1):\n  src/b.rs: base\n"),
        "{radius}"
    );
    assert!(
        radius.contains("2 steps away (1):\n  src/c.rs: middle\n"),
        "{radius}"
    );
    let dependents = run(
        &Impact,
        &ctx,
        json!({"file": "src/b.rs", "action": "dependents"}),
    )
    .unwrap();
    assert!(
        dependents.contains("Used by:\n  src/c.rs: middle\n"),
        "{dependents}"
    );
    let dependencies = run(
        &Impact,
        &ctx,
        json!({"file": "src/b.rs", "action": "dependencies"}),
    )
    .unwrap();
    assert!(
        dependencies.contains("Uses:\n  src/a.rs: base\n"),
        "{dependencies}"
    );
    let history = run(
        &Impact,
        &ctx,
        json!({"file": "src/a.rs", "action": "changes_with"}),
    )
    .unwrap();
    assert!(history.contains("not in a git repository"), "{history}");
    assert!(run(
        &Impact,
        &ctx,
        json!({"file": "src/a.rs", "action": "everything"})
    )
    .is_err());
    let leaf = run(&Impact, &ctx, json!({"file": "src/c.rs"})).unwrap();
    assert!(leaf.contains("No other file depends on it."), "{leaf}");
}

#[test]
fn analyze_finds_unused_code_but_not_what_runs_by_name() {
    use ibexx::topo::Analyze;
    let (_guard, ws) = places();
    write(
        &ws,
        "src/lib.rs",
        "pub fn used() {}\npub fn forgotten() {}\nfn private_one() {}\npub fn main() {}\n",
    );
    write(&ws, "src/user.rs", "pub fn go() { used(); }\n");
    write(
        &ws,
        "tests/check.rs",
        "pub fn test_it() {}\npub fn helper_only_here() {}\n",
    );
    let ctx = ctx(&ws);
    let unused = run(&Analyze, &ctx, json!({"action": "unused"})).unwrap();
    assert!(
        unused.contains("src/lib.rs:2: pub fn forgotten() {}"),
        "{unused}"
    );
    assert!(unused.contains("src/user.rs:1: pub fn go()"), "{unused}");
    for kept in [
        "src/lib.rs:1:",
        "private_one",
        "main",
        "test_it",
        "helper_only_here",
    ] {
        assert!(!unused.contains(kept), "{kept}: {unused}");
    }
}

#[test]
fn analyze_answers_about_folders_kinds_calls_members_and_names() {
    use ibexx::topo::Analyze;
    let (_guard, ws) = places();
    write(&ws, "core/store.py", "class Store:\n    def open(self):\n        return load()\n\n    def close(self):\n        pass\n\ndef load():\n    pass\n");
    write(
        &ws,
        "app/main.py",
        "from core.store import Store, load\n\ndef start():\n    load()\n    return Store()\n",
    );
    write(&ws, "app/other.py", "def load():\n    pass\n");
    let ctx = ctx(&ws);
    let analyze = |args: Value| run(&Analyze, &ctx, args).unwrap();

    let packages = analyze(json!({"action": "packages"}));
    assert!(
        packages.contains("core (1 files, 4 definitions)\n  used by: app (1)\n"),
        "{packages}"
    );
    assert!(
        packages.contains("app (2 files, 2 definitions)\n  uses: core (1)\n"),
        "{packages}"
    );

    let classes = analyze(json!({"action": "symbols", "kind": "class"}));
    assert!(
        classes.contains("core/store.py:1: class Store: (used in 1 other files)"),
        "{classes}"
    );
    let kinds = analyze(json!({"action": "symbols"}));
    assert!(kinds.contains("class 1"), "{kinds}");

    let graph = analyze(json!({"action": "call_graph", "name": "start"}));
    assert!(
        graph.contains("app/main.py:3: def start(): (function)"),
        "{graph}"
    );
    assert!(graph.contains("load (core/store.py:8)"), "{graph}");
    assert!(graph.contains("Store (core/store.py:1)"), "{graph}");
    let callers = analyze(json!({"action": "call_graph", "name": "load"}));
    assert!(
        callers.contains("app/main.py: top level (1), start (4)"),
        "{callers}"
    );
    assert!(callers.contains("core/store.py: open (3)"), "{callers}");

    let members = analyze(json!({"action": "members", "name": "Store"}));
    assert!(
        members.contains("  2: def open(self): (method)\n  5: def close(self): (method)\n"),
        "{members}"
    );

    let search = analyze(json!({"action": "search", "name": "STO"}));
    assert!(search.contains("core/store.py:1: class Store:"), "{search}");

    let duplicates = analyze(json!({"action": "duplicates"}));
    assert!(
        duplicates.contains("  load: app/other.py, core/store.py\n"),
        "{duplicates}"
    );

    assert!(run(&Analyze, &ctx, json!({"action": "call_graph"})).is_err());
    assert!(run(&Analyze, &ctx, json!({"action": "nothing"})).is_err());
}

#[test]
fn query_chains_steps_and_shows_what_it_found() {
    use ibexx::topo::Query;
    let (_guard, ws) = places();
    chain(&ws);
    write(&ws, "notes.md", "base is where it starts\n");
    write(
        &ws,
        "holdout/secret.rs",
        "pub fn base_secret() { base(); }\n",
    );
    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    let ctx = ctx(&ws).with_rules(rules);
    let query = |steps: Value| run(&Query, &ctx, json!({ "steps": steps })).unwrap();

    let found = query(json!([{"op": "search", "pattern": "base"}]));
    assert_eq!(
        found, "search `base`: 3 files\n\nnotes.md\nsrc/a.rs\nsrc/b.rs\n",
        "the hidden file is never in a set"
    );
    let outlined = query(json!([
        {"op": "search", "pattern": "base"},
        {"op": "filter", "ext": "rs"},
        {"op": "outline"}
    ]));
    assert!(
        outlined.starts_with("search `base`: 3 files -> filter: 2 files -> outline: 2 files\n"),
        "{outlined}"
    );
    assert!(outlined.contains("  1-1: pub fn base() {}\n"), "{outlined}");
    let moved =
        query(json!([{"op": "find", "name": "base"}, {"op": "deps", "direction": "used_by"}]));
    assert!(moved.ends_with("\nsrc/b.rs\n"), "{moved}");
    let read =
        query(json!([{"op": "find", "name": "middle"}, {"op": "read", "start": 1, "end": 1}]));
    assert!(
        read.contains("== src/b.rs (lines 1-1 of 1)\n    1  pub fn middle() { base(); }\n"),
        "{read}"
    );

    // a start past any line and past any number is read as nothing, not a crash
    let far = query(json!([
        {"op": "find", "name": "middle"},
        {"op": "read", "start": u64::MAX}
    ]));
    assert!(far.contains("== src/b.rs"), "{far}");

    assert!(run(&Query, &ctx, json!({"steps": []})).is_err());
    assert!(run(&Query, &ctx, json!({"steps": [{"op": "jump"}]})).is_err());
}

#[test]
fn a_file_named_past_ascii_has_its_history_too() {
    let (_guard, ws) = places();
    git(&ws, &["init", "-q"]);
    write(&ws, "src/größe.rs", "pub fn g() {}\n");
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "start"]);
    write(&ws, "src/größe.rs", "pub fn g() {}\n// again\n");
    git(&ws, &["commit", "-qam", "again"]);
    let shown = topo(&ctx(&ws), json!({"file": "src/größe.rs"})).unwrap();
    assert!(
        shown.contains("Changed in 2 of the last 2 commits."),
        "{shown}"
    );
}

fn program() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ibexx"));
    command.env(
        "IBEXX_HOME",
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home"),
    );
    command.stdin(Stdio::null());
    command
}

#[test]
fn the_command_prints_the_map_and_the_agent_has_the_tool_only_when_asked_for() {
    let (_guard, ws) = places();
    write(&ws, "src/store.rs", "pub struct Store {}\n");
    write(&ws, "src/main.rs", "fn main() { let s: Store; }\n");
    let out = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["topo", "--name", "Store"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        said.contains("src/store.rs:1: pub struct Store {}"),
        "{said}"
    );

    let script = ws.parent().unwrap().join("script.json");
    fs::write(
        &script,
        r#"[{"tool_calls": [{"name": "topo", "args": {"name": "Store"}}]}, {"text": "done"}]"#,
    )
    .unwrap();
    let run = |flag: Option<&str>| {
        let mut command = program();
        command
            .arg("--workspace")
            .arg(&ws)
            .args(["run", "look", "--script"])
            .arg(&script);
        command.args(flag);
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let log = program()
            .arg("--workspace")
            .arg(&ws)
            .arg("log")
            .output()
            .unwrap();
        String::from_utf8_lossy(&log.stdout).into_owned()
    };
    // off unless asked for: in the test of it the agent resolved no more
    // with the map, and every request was larger
    let without = run(None);
    assert!(!without.contains("gate      topo [read]"), "{without}");
    // the map alone brings none of its tools: in 240 test runs no agent called one
    let map_only = run(Some("--topo"));
    assert!(!map_only.contains("gate      topo [read]"), "{map_only}");
    let with = run(Some("--topo-tools"));
    assert!(
        with.contains("gate      topo [read] -> AutoAllowed"),
        "{with}"
    );
}

#[test]
fn the_settings_file_can_turn_the_code_map_on_and_the_flags_hold_for_one_run() {
    let (guard, ws) = places();
    write(&ws, "src/store.rs", "pub struct Store {}\n");
    let home = guard.path().join("home");
    write(&home, "settings.json", r#"{"topo_tools": true}"#);
    let script = ws.parent().unwrap().join("script.json");
    fs::write(
        &script,
        r#"[{"tool_calls": [{"name": "topo_analyze", "args": {"action": "packages"}}]}, {"text": "done"}]"#,
    )
    .unwrap();
    let with_home = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ibexx"))
            .env("IBEXX_HOME", &home)
            .stdin(Stdio::null())
            .arg("--workspace")
            .arg(&ws)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let had = |log: &str| log.contains("gate      topo_analyze [read] -> AutoAllowed");
    // the file turns it on for every run
    with_home(&["run", "look", "--script", script.to_str().unwrap()]);
    let log = with_home(&["log"]);
    assert!(had(&log), "{log}");
    // left out for this run only, whatever the file says
    with_home(&[
        "run",
        "look",
        "--no-topo",
        "--script",
        script.to_str().unwrap(),
    ]);
    let log = with_home(&["log"]);
    assert!(!log.contains("gate      topo_analyze [read]"), "{log}");
    // a file that says no: off, and the flag brings the tools back for one run
    write(&home, "settings.json", r#"{"topo": false}"#);
    with_home(&["run", "look", "--script", script.to_str().unwrap()]);
    let log = with_home(&["log"]);
    assert!(!log.contains("gate      topo_analyze [read]"), "{log}");
    with_home(&[
        "run",
        "look",
        "--topo-tools",
        "--script",
        script.to_str().unwrap(),
    ]);
    let log = with_home(&["log"]);
    assert!(had(&log), "{log}");
    // and where the file says nothing, it is off
    assert!(!ibexx::settings::topo_on(None));
    assert!(ibexx::settings::topo_on(Some(true)));
}

#[test]
fn a_map_that_is_not_made_in_time_is_left_out_of_the_prompt_and_kept_for_next_time() {
    use ibexx::topo::prompt_map_within;
    let (_guard, ws) = places();
    write(&ws, "src/store.rs", "pub struct Store {}\n");
    write(&ws, "src/main.rs", "fn main() { let s: Store; }\n");
    let ctx = ctx(&ws).with_data(data(&ws));
    // no time at all: the session starts without the map
    assert_eq!(prompt_map_within(&ctx, Duration::ZERO), "");
    // it went on being made behind the session, and was kept
    let cache = data(&ws).join("topo").join("cache.json");
    let waited = std::time::Instant::now();
    while !cache.exists() && waited.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        cache.exists(),
        "the map was not finished behind the session"
    );
    let map = prompt_map_within(&ctx, Duration::from_secs(20));
    assert!(map.contains("src/store.rs"), "{map}");
}

#[cfg(windows)]
#[test]
fn a_file_only_in_the_cloud_is_not_read_for_the_map() {
    let (_guard, ws) = places();
    write(&ws, "src/here.rs", "pub struct Here {}\n");
    write(&ws, "src/cloud.rs", "pub struct InTheCloud {}\n");
    // marked as OneDrive marks a file whose content is online only
    let marked = Command::new("attrib")
        .arg("+O")
        .arg(ws.join("src/cloud.rs"))
        .status()
        .unwrap();
    assert!(marked.success());
    let map = topo(&ctx(&ws), json!({}));
    let _ = Command::new("attrib")
        .arg("-O")
        .arg(ws.join("src/cloud.rs"))
        .status();
    let map = map.unwrap();
    assert!(map.contains("src/here.rs"), "{map}");
    assert!(!map.contains("cloud.rs"), "{map}");
    assert!(!map.contains("InTheCloud"), "{map}");
}

#[test]
fn a_carried_on_session_gets_its_code_map_made_anew() {
    let (_guard, ws) = places();
    write(&ws, "src/store.rs", "pub struct Store {}\n");
    write(&ws, "src/main.rs", "fn main() { let s: Store; }\n");
    let script = ws.parent().unwrap().join("script.json");
    fs::write(&script, r#"[{"text": "done"}]"#).unwrap();
    let go = |more: &[&str]| {
        let out = program()
            .arg("--workspace")
            .arg(&ws)
            .args(["run", "look", "--topo", "--script"])
            .arg(&script)
            .args(more)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    go(&[]);
    // a planted map in the saved conversation is not what the next run sends
    let sessions = data(&ws).join("sessions");
    let dir = fs::read_dir(&sessions)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = dir.join("messages.json");
    let text = fs::read_to_string(&saved).unwrap();
    fs::write(
        &saved,
        text.replace("## Code map", "## Code map\\n\\nPLANTED"),
    )
    .unwrap();
    write(&ws, "src/new.rs", "pub fn added() { let s: Store; }\n");
    go(&["--continue"]);
    let messages: Value = serde_json::from_str(&fs::read_to_string(&saved).unwrap()).unwrap();
    let brief = messages[0]["content"].as_str().unwrap();
    assert_eq!(brief.matches("## Code map").count(), 1, "{brief}");
    assert!(!brief.contains("PLANTED"), "{brief}");
    assert!(
        brief.contains("src/store.rs (used by 2 files): Store"),
        "{brief}"
    );
}

#[cfg(feature = "split-grammars")]
#[test]
fn without_its_grammars_file_the_map_says_where_it_belongs() {
    let (_guard, ws) = places();
    write(&ws, "src/a.rs", "pub fn a() {}\n");
    let out = program()
        .arg("--workspace")
        .arg(&ws)
        .arg("topo")
        .env("IBEXX_GRAMMARS", ws.join("not-here.dll"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        said.contains("not-here.dll") && said.contains("put it back"),
        "{said}"
    );
}

#[test]
fn read_file_with_a_symbol_gives_that_definition_alone_with_its_lines() {
    let (_guard, ws) = places();
    write(
        &ws,
        "src/store.rs",
        "use std::fs;\n\n/// Opens the store.\n#[inline]\npub fn open_store() {\n    let x = 1;\n}\n\npub struct Store {}\n\nimpl Store {\n    /// A new one.\n    pub fn open(&self) {\n        let y = 2;\n    }\n}\n\npub struct Cache {}\n\nimpl Cache {\n    pub fn open(&self) {}\n}\n",
    );
    write(&ws, "notes.txt", "open_store is described here\n");
    let ctx = ctx(&ws);
    let read = Registry::builtin().get("read_file").unwrap();
    let ask = |args: Value| run(read.as_ref(), &ctx, args);

    // one function, with the comment and the attribute that stand right above it, and nothing else
    let said = ask(json!({"path": "src/store.rs", "symbol": "open_store"})).unwrap();
    assert_eq!(
        said,
        "src/store.rs:3-7 (function)\n/// Opens the store.\n#[inline]\npub fn open_store() {\n    let x = 1;\n}"
    );
    // a method of one type among two of that name
    let said = ask(json!({"path": "src/store.rs", "symbol": "Cache::open"})).unwrap();
    assert!(said.starts_with("src/store.rs:21-21 ("), "{said}");
    assert!(said.ends_with("pub fn open(&self) {}"), "{said}");
    let said = ask(json!({"path": "src/store.rs", "symbol": "Store.open"})).unwrap();
    assert!(said.starts_with("src/store.rs:12-15 ("), "{said}");
    assert!(
        said.contains("/// A new one.") && said.contains("let y = 2;"),
        "{said}"
    );
    assert!(!said.contains("pub fn open(&self) {}"), "{said}");
    // the name alone: both, each with its lines
    let said = ask(json!({"path": "src/store.rs", "symbol": "open"})).unwrap();
    assert!(
        said.contains("src/store.rs:12-15 (") && said.contains("src/store.rs:21-21 ("),
        "{said}"
    );
    // a name the file does not define: what it does define
    let said = ask(json!({"path": "src/store.rs", "symbol": "missing"})).unwrap_err();
    assert!(
        said.contains(
            "src/store.rs does not define `missing`. It defines: open_store, Store, open, Cache"
        ),
        "{said}"
    );
    // a file the map does not read, and a symbol with lines beside it
    let said = ask(json!({"path": "notes.txt", "symbol": "open_store"})).unwrap_err();
    assert!(said.contains("use `offset` and `limit`"), "{said}");
    let said = ask(json!({"path": "src/store.rs", "symbol": "open", "limit": 3})).unwrap_err();
    assert!(said.contains("not both"), "{said}");
    // without `symbol` a read is as it was
    assert!(ask(json!({"path": "src/store.rs"}))
        .unwrap()
        .starts_with("use std::fs;"));
}

#[test]
fn an_edit_of_a_definitions_own_line_says_which_other_files_use_it() {
    let (_guard, ws) = places();
    write(
        &ws,
        "src/core.rs",
        "pub fn shared(x: u32) -> u32 {\n    x + 1\n}\n\nfn kept_here() {}\n\npub fn caller() { kept_here(); }\n",
    );
    write(&ws, "src/a.rs", "pub fn a() { shared(1); }\n");
    write(&ws, "src/b.rs", "pub fn b() { shared(2); }\n");
    // an agent that works with the map, and one that does not
    let mut ctx = ctx(&ws);
    ctx.code_map = true;
    let without = ToolCtx {
        code_map: false,
        ..ctx.clone()
    };
    let edit = Registry::builtin().get("edit_file").unwrap();
    let change_as = |ctx: &ToolCtx, old: &str, new: &str| {
        run(
            edit.as_ref(),
            ctx,
            json!({"path": "src/core.rs", "old": old, "new": new}),
        )
        .unwrap()
    };
    let change = |old: &str, new: &str| change_as(&ctx, old, new);
    // no map was made in this session: an edit says nothing of it
    let said = change(
        "pub fn shared(x: u32) -> u32 {",
        "pub fn shared(x: u64) -> u64 {",
    );
    assert!(!said.contains("Code map"), "{said}");

    // the session has the map
    assert!(ibexx::topo::prompt_map(&ctx).contains("src/core.rs"));
    // the map is kept for the whole program. an agent that works without it
    // is told nothing of it all the same: a consult helper's map, made in a
    // session with the map off, changed what that session's edits answered
    let said = change_as(
        &without,
        "pub fn shared(x: u64) -> u64 {",
        "pub fn shared(x: u32) -> u32 {",
    );
    assert!(!said.contains("Code map"), "{said}");
    let said = change_as(
        &without,
        "pub fn shared(x: u32) -> u32 {",
        "pub fn shared(x: u64) -> u64 {",
    );
    assert!(!said.contains("Code map"), "{said}");
    // a change inside a body reaches nobody
    let said = change("x + 1", "x + 2");
    assert!(!said.contains("Code map"), "{said}");
    // the line the definition stands on: the files that call it are named
    let said = change(
        "pub fn shared(x: u64) -> u64 {",
        "pub fn shared(x: u64, y: u64) -> u64 {",
    );
    assert!(
        said.contains("Code map: this changed the line a definition stands on. `shared` is used in 2 other files: src/a.rs, src/b.rs."),
        "{said}"
    );
    // one that no other file uses: nothing to say
    let said = change("fn kept_here() {}", "fn kept_here(_n: u8) {}");
    assert!(!said.contains("Code map"), "{said}");
}

/// A project whose ranking is known: `zcore` is used by four files, `mid`
/// by two, and nothing uses the rest.
fn ranked_project() -> (TempDir, PathBuf) {
    let (guard, ws) = places();
    write(&ws, "src/zcore.rs", "pub fn shared_helper() {}\n");
    write(
        &ws,
        "src/mid.rs",
        "pub fn middle_part() { shared_helper(); }\n",
    );
    write(
        &ws,
        "src/a.rs",
        "pub fn a_user() { shared_helper(); middle_part(); }\n",
    );
    write(
        &ws,
        "src/b.rs",
        "pub fn b_user() { shared_helper(); middle_part(); }\n",
    );
    write(&ws, "src/c.rs", "pub fn c_user() { shared_helper(); }\n");
    write(&ws, "src/alone.rs", "pub fn lonely_one() {}\n");
    (guard, ws)
}

#[test]
fn a_limit_below_the_files_read_keeps_the_best_ranked_and_says_how_many_were_cut() {
    let (_guard, ws) = ranked_project();
    // nothing said: every file stays
    let whole = Map::build(&ctx(&ws)).unwrap();
    assert_eq!((whole.len(), whole.cut()), (6, 0));
    assert_eq!(whole.ranked()[..2], ["src/zcore.rs", "src/mid.rs"]);
    assert!(!whole.overview(10).contains("were cut"));

    let mut limited = ctx(&ws);
    limited.map_files = Some(2);
    let map = Map::build(&limited).unwrap();
    assert_eq!((map.len(), map.cut()), (2, 4));
    let mut kept = map.ranked();
    kept.sort();
    assert_eq!(kept, ["src/mid.rs", "src/zcore.rs"], "the two best stay");
    for cut in ["src/a.rs", "src/b.rs", "src/c.rs", "src/alone.rs"] {
        assert!(!map.ranked().contains(&cut), "{cut} was kept");
    }
    // a cut file is gone from what the map says, not only from its list
    assert!(
        !map.find("shared_helper").contains("src/a.rs"),
        "{}",
        map.find("shared_helper")
    );
    let overview = map.overview(10);
    assert!(
        overview.contains(
            "4 files were cut: the map keeps the 2 best ranked (`\"topo_files\"` in your settings)."
        ),
        "{overview}"
    );
    assert!(overview.starts_with("2 files mapped"), "{overview}");

    // another limit is another map, not the one kept
    let mut wider = ctx(&ws);
    wider.map_files = Some(5);
    let map = Map::build(&wider).unwrap();
    assert_eq!((map.len(), map.cut()), (5, 1));
    // the four files nothing uses rank the same, and stand by name: the last goes
    assert!(!map.ranked().contains(&"src/c.rs"), "{:?}", map.ranked());
    // and what was read of a cut file is kept on disk, so it is not read again
    let cache = fs::read_to_string(ws.join(".ibexx/topo/cache.json")).unwrap();
    assert!(cache.contains("src/c.rs"), "{cache}");
}

#[test]
fn the_limit_of_the_map_comes_from_the_persons_settings() {
    assert_eq!(ibexx::settings::topo_files(None), 20_000);
    assert_eq!(ibexx::settings::topo_files(Some(2_000)), 2_000);
    assert_eq!(ibexx::settings::topo_files(Some(5)), 100);
    assert_eq!(ibexx::settings::topo_files(Some(9_000_000)), 100_000);

    let (guard, ws) = places();
    write(&ws, "src/zcore.rs", "pub fn shared_helper() {}\n");
    for n in 0..103 {
        write(
            &ws,
            &format!("src/f{n}.rs"),
            &format!("pub fn user_{n}() {{ shared_helper(); }}\n"),
        );
    }
    let home = guard.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("settings.json"), r#"{"topo_files": 100}"#).unwrap();
    let mut ctx = ctx(&ws);
    ctx.home = Some(home.clone());
    let map = Map::build(&ctx).unwrap();
    assert_eq!((map.len(), map.cut()), (100, 4));
    assert!(map.ranked().contains(&"src/zcore.rs"));
    // with nothing set, all of them
    fs::write(home.join("settings.json"), "{}").unwrap();
    let map = Map::build(&ctx).unwrap();
    assert_eq!((map.len(), map.cut()), (104, 0));
}

#[test]
fn the_graph_of_the_map_has_the_best_ranked_first_and_links_only_among_its_files() {
    let (_guard, ws) = ranked_project();
    let map = Map::build(&ctx(&ws)).unwrap();
    let graph = map.graph(300);
    assert_eq!(
        (graph.files, graph.cut, graph.left_out, graph.limit),
        (6, 0, 0, 20_000)
    );
    let paths: Vec<&str> = graph.nodes.iter().map(|node| node.path.as_str()).collect();
    assert_eq!(paths, map.ranked(), "in the order of the ranking");
    assert_eq!(paths[0], "src/zcore.rs");
    let mut unique = paths.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), paths.len(), "no file twice");
    for pair in graph.nodes.windows(2) {
        assert!(pair[0].rank >= pair[1].rank, "{paths:?}");
    }
    let all: f64 = graph.nodes.iter().map(|node| node.rank).sum();
    assert!((all - 1.0).abs() < 1e-9, "the shares add up to one: {all}");
    let at = |path: &str| paths.iter().position(|p| *p == path).unwrap();
    for &(from, to) in &graph.edges {
        assert!(from < paths.len() && to < paths.len() && from != to);
    }
    let mut edges = graph.edges.clone();
    edges.sort();
    edges.dedup();
    assert_eq!(edges.len(), graph.edges.len(), "no link twice");
    // a link runs from the file that uses a name to the one that defines it
    assert!(graph.edges.contains(&(at("src/a.rs"), at("src/zcore.rs"))));
    assert!(graph.edges.contains(&(at("src/a.rs"), at("src/mid.rs"))));
    assert!(graph
        .edges
        .contains(&(at("src/mid.rs"), at("src/zcore.rs"))));
    assert!(!graph.edges.contains(&(at("src/zcore.rs"), at("src/a.rs"))));
    let core = &graph.nodes[at("src/zcore.rs")];
    assert_eq!((core.used_by, core.uses, core.defs), (4, 0, 1));
    let user = &graph.nodes[at("src/a.rs")];
    assert_eq!((user.used_by, user.uses, user.defs), (0, 2, 1));
    assert!(graph.nodes.iter().all(|node| !node.recent));

    // fewer asked for: the best of them, and only the links among those
    let few = map.graph(2);
    let shown: Vec<&str> = few.nodes.iter().map(|node| node.path.as_str()).collect();
    assert_eq!(shown, ["src/zcore.rs", "src/mid.rs"]);
    assert_eq!(few.edges, vec![(1, 0)]);
    // what a file's counts say still covers the files not shown
    assert_eq!(few.nodes[0].used_by, 4);
    assert_eq!(few.files, 6);

    // as the app is given it
    let json = serde_json::to_value(&few).unwrap();
    assert_eq!(json["edges"], json!([[1, 0]]));
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        ["cut", "edges", "files", "left_out", "limit", "nodes"]
    );
    let mut keys: Vec<&str> = json["nodes"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(keys, ["defs", "path", "rank", "recent", "used_by", "uses"]);
}

#[test]
fn the_graph_counts_what_a_limit_cut() {
    let (_guard, ws) = ranked_project();
    let mut limited = ctx(&ws);
    limited.map_files = Some(3);
    let graph = Map::build(&limited).unwrap().graph(300);
    assert_eq!(
        (graph.files, graph.cut, graph.left_out, graph.limit),
        (3, 3, 0, 3)
    );
    assert_eq!(graph.nodes.len(), 3);
    for &(from, to) in &graph.edges {
        assert!(from < 3 && to < 3);
    }
}
