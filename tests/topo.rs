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
        "import util as u\n\ndef go():\n    u.helper()\n",
    );
    // a module that is not in the project: its `helper` is not this one
    write(
        &ws,
        "d.py",
        "import pkg.util as u\n\ndef go():\n    u.helper()\n",
    );
    let util = topo(&ctx(&ws), json!({"file": "util.py"})).unwrap();
    assert!(util.contains("Used by:\n"), "{util}");
    assert!(util.contains("  a.py: helper\n"), "{util}");
    assert!(util.contains("  c.py: helper\n"), "{util}");
    assert!(!util.contains("b.py"), "{util}");
    assert!(!util.contains("d.py"), "{util}");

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

/// What the map says a file uses: each file, the names taken from it, and
/// whether an import says so (1) or only a name's spelling (0).
fn uses(ws: &Path, path: &str) -> Vec<(String, Vec<String>, u8)> {
    let facts = ibexx::topo::file_facts(&ctx(ws), path).unwrap();
    let mut uses: Vec<(String, Vec<String>, u8)> = facts
        .uses
        .into_iter()
        .map(|link| (link.path, link.names, link.kind))
        .collect();
    uses.sort();
    uses
}

fn link(path: &str, names: &[&str], kind: u8) -> (String, Vec<String>, u8) {
    let names = names.iter().map(|name| name.to_string()).collect();
    (path.to_string(), names, kind)
}

#[test]
fn an_import_proves_a_link_in_every_family_of_languages() {
    let (_guard, ws) = places();
    write(&ws, "rs/src/lib.rs", "pub mod store;\npub mod user;\n");
    write(&ws, "rs/src/store.rs", "pub fn save_item() {}\n");
    write(
        &ws,
        "rs/src/user.rs",
        "use crate::store::save_item;\n\npub fn run() {\n    save_item();\n}\n",
    );
    assert_eq!(
        uses(&ws, "rs/src/user.rs"),
        [link("rs/src/store.rs", &["save_item"], 1)]
    );
    // `mod store;` says the file is there: it is no use of it
    assert!(uses(&ws, "rs/src/lib.rs").is_empty());

    write(&ws, "py/pkg/__init__.py", "");
    write(&ws, "py/pkg/store.py", "def save_item():\n    pass\n");
    write(
        &ws,
        "py/pkg/user.py",
        "from .store import save_item\n\ndef run():\n    save_item()\n",
    );
    write(
        &ws,
        "py/app/main.py",
        "from pkg.store import save_item\n\nsave_item()\n",
    );
    write(
        &ws,
        "py/app/other.py",
        "import pkg.store\n\npkg.store.save_item()\n",
    );
    for user in ["py/pkg/user.py", "py/app/main.py", "py/app/other.py"] {
        assert_eq!(
            uses(&ws, user),
            [link("py/pkg/store.py", &["save_item"], 1)],
            "{user}"
        );
    }

    // one family: each `saveItem` is the one its file imports
    write(&ws, "web/store.ts", "export function saveItem() {}\n");
    write(
        &ws,
        "web/user.ts",
        "import { saveItem } from './store';\n\nexport function run() {\n  saveItem();\n}\n",
    );
    write(
        &ws,
        "js/store.js",
        "function saveItem() {}\nmodule.exports = { saveItem };\n",
    );
    write(
        &ws,
        "js/user.js",
        "const { saveItem } = require('./store');\n\nfunction run() {\n  saveItem();\n}\n",
    );
    assert_eq!(
        uses(&ws, "web/user.ts"),
        [link("web/store.ts", &["saveItem"], 1)]
    );
    assert_eq!(
        uses(&ws, "js/user.js"),
        [link("js/store.js", &["saveItem"], 1)]
    );

    write(&ws, "go/go.mod", "module example.com/shop\n\ngo 1.22\n");
    write(
        &ws,
        "go/store/store.go",
        "package store\n\nfunc SaveItem() {}\n",
    );
    write(
        &ws,
        "go/cmd/main.go",
        "package main\n\nimport \"example.com/shop/store\"\n\nfunc main() {\n\tstore.SaveItem()\n}\n",
    );
    assert_eq!(
        uses(&ws, "go/cmd/main.go"),
        [link("go/store/store.go", &["SaveItem"], 1)]
    );

    write(
        &ws,
        "java/shop/store/ItemStore.java",
        "package shop.store;\n\npublic class ItemStore {\n    public void saveItem() {}\n}\n",
    );
    write(
        &ws,
        "java/shop/app/User.java",
        "package shop.app;\n\nimport shop.store.ItemStore;\n\npublic class User {\n    void run() {\n        ItemStore store = new ItemStore();\n    }\n}\n",
    );
    assert_eq!(
        uses(&ws, "java/shop/app/User.java"),
        [link("java/shop/store/ItemStore.java", &["ItemStore"], 1)]
    );

    // a header, and the file of its name that defines what it declares
    write(&ws, "c/inc/store.h", "void save_item(void);\n");
    write(
        &ws,
        "c/src/store.c",
        "#include \"../inc/store.h\"\n\nvoid save_item(void) {}\n",
    );
    write(
        &ws,
        "c/src/user.c",
        "#include \"../inc/store.h\"\n\nvoid run(void) {\n    save_item();\n}\n",
    );
    assert_eq!(
        uses(&ws, "c/src/user.c"),
        [
            link("c/inc/store.h", &["save_item"], 1),
            link("c/src/store.c", &["save_item"], 1)
        ]
    );

    write(
        &ws,
        "cs/Store/ItemStore.cs",
        "namespace Shop.Store\n{\n    public class ItemStore { }\n}\n",
    );
    write(
        &ws,
        "cs/App/User.cs",
        "using Shop.Store;\n\nnamespace Shop.App\n{\n    public class User\n    {\n        void Run() { var store = new ItemStore(); }\n    }\n}\n",
    );
    assert_eq!(
        uses(&ws, "cs/App/User.cs"),
        [link("cs/Store/ItemStore.cs", &["ItemStore"], 1)]
    );

    write(&ws, "rb/lib/store.rb", "class ItemStore\nend\n");
    write(
        &ws,
        "rb/lib/user.rb",
        "require_relative 'store'\n\nclass User\n  def run\n    ItemStore.new\n  end\nend\n",
    );
    assert_eq!(
        uses(&ws, "rb/lib/user.rb"),
        [link("rb/lib/store.rb", &["ItemStore"], 1)]
    );

    write(
        &ws,
        "php/src/Store/ItemStore.php",
        "<?php\nnamespace Shop\\Store;\n\nclass ItemStore {}\n",
    );
    write(
        &ws,
        "php/src/App/User.php",
        "<?php\nnamespace Shop\\App;\n\nuse Shop\\Store\\ItemStore;\n\nclass User {\n    function run() {\n        return new ItemStore();\n    }\n}\n",
    );
    assert_eq!(
        uses(&ws, "php/src/App/User.php"),
        [link("php/src/Store/ItemStore.php", &["ItemStore"], 1)]
    );
}

#[test]
fn a_name_two_files_define_links_only_to_the_one_imported() {
    let (_guard, ws) = places();
    write(&ws, "src/lib.rs", "pub mod a;\npub mod b;\npub mod user;\n");
    write(&ws, "src/a.rs", "pub fn load_config() {}\n");
    write(&ws, "src/b.rs", "pub fn load_config() {}\n");
    write(
        &ws,
        "src/user.rs",
        "use crate::a::load_config;\n\npub fn run() {\n    load_config();\n}\n",
    );
    // with no import it could be either, and is said to be neither
    write(&ws, "src/none.rs", "pub fn go() {\n    load_config();\n}\n");
    assert_eq!(
        uses(&ws, "src/user.rs"),
        [link("src/a.rs", &["load_config"], 1)]
    );
    assert!(uses(&ws, "src/none.rs").is_empty());
    let b = topo(&ctx(&ws), json!({"file": "src/b.rs"})).unwrap();
    assert!(b.contains("Used by: no other file."), "{b}");

    write(&ws, "py/a.py", "def load_config():\n    pass\n");
    write(&ws, "py/b.py", "def load_config():\n    pass\n");
    write(
        &ws,
        "py/user.py",
        "from a import load_config\n\nload_config()\n",
    );
    // through the module's name
    write(&ws, "py/handle.py", "import b\n\nb.load_config()\n");
    assert_eq!(
        uses(&ws, "py/user.py"),
        [link("py/a.py", &["load_config"], 1)]
    );
    assert_eq!(
        uses(&ws, "py/handle.py"),
        [link("py/b.py", &["load_config"], 1)]
    );

    write(&ws, "web/a.ts", "export function loadConfig() {}\n");
    write(&ws, "web/b.ts", "export function loadConfig() {}\n");
    write(
        &ws,
        "web/user.ts",
        "import { loadConfig } from './b';\n\nloadConfig();\n",
    );
    assert_eq!(
        uses(&ws, "web/user.ts"),
        [link("web/b.ts", &["loadConfig"], 1)]
    );

    write(&ws, "go/go.mod", "module example.com/shop\n");
    write(&ws, "go/a/a.go", "package a\n\nfunc LoadConfig() {}\n");
    write(&ws, "go/b/b.go", "package b\n\nfunc LoadConfig() {}\n");
    write(
        &ws,
        "go/cmd/main.go",
        "package main\n\nimport \"example.com/shop/b\"\n\nfunc main() {\n\tb.LoadConfig()\n}\n",
    );
    // a file of the same package needs no import
    write(
        &ws,
        "go/a/mate.go",
        "package a\n\nfunc Run() {\n\tLoadConfig()\n}\n",
    );
    assert_eq!(
        uses(&ws, "go/cmd/main.go"),
        [link("go/b/b.go", &["LoadConfig"], 1)]
    );
    assert_eq!(
        uses(&ws, "go/a/mate.go"),
        [link("go/a/a.go", &["LoadConfig"], 1)]
    );
}

#[test]
fn a_name_one_file_defines_links_without_an_import_and_says_it_is_by_name() {
    let (_guard, ws) = places();
    // C needs no header to call a function
    write(&ws, "c/store.c", "void save_item(void) {}\n");
    write(&ws, "c/user.c", "void run(void) {\n    save_item();\n}\n");
    assert_eq!(
        uses(&ws, "c/user.c"),
        [link("c/store.c", &["save_item"], 0)]
    );
    // a header and the file it declares are one definer, not two
    write(&ws, "c/store.h", "void save_item(void);\n");
    assert_eq!(
        uses(&ws, "c/user.c"),
        [
            link("c/store.c", &["save_item"], 0),
            link("c/store.h", &["save_item"], 0)
        ]
    );
    // Ruby that loads its classes by their names
    write(&ws, "rb/lib/store.rb", "class ItemStore\nend\n");
    write(
        &ws,
        "rb/app/auto.rb",
        "class Auto\n  def run\n    ItemStore.new\n  end\nend\n",
    );
    assert_eq!(
        uses(&ws, "rb/app/auto.rb"),
        [link("rb/lib/store.rb", &["ItemStore"], 0)]
    );
    write(&ws, "rs/zcore.rs", "pub fn shared_helper() {}\n");
    write(&ws, "rs/a.rs", "pub fn a() { shared_helper(); }\n");
    assert_eq!(
        uses(&ws, "rs/a.rs"),
        [link("rs/zcore.rs", &["shared_helper"], 0)]
    );
}

#[test]
fn an_import_with_no_name_matched_is_still_a_link() {
    let (_guard, ws) = places();
    write(&ws, "src/lib.rs", "pub mod store;\npub mod user;\n");
    write(&ws, "src/store.rs", "pub fn save_item() {}\n");
    write(&ws, "src/user.rs", "use crate::store;\n\npub fn run() {}\n");
    assert_eq!(uses(&ws, "src/user.rs"), [link("src/store.rs", &[], 1)]);
    // the tool says so in words, with no name to show
    let user = topo(&ctx(&ws), json!({"file": "src/user.rs"})).unwrap();
    assert!(user.contains("Uses:\n  src/store.rs: imported\n"), "{user}");
    let store = topo(&ctx(&ws), json!({"file": "src/store.rs"})).unwrap();
    assert!(
        store.contains("Used by:\n  src/user.rs: imported\n"),
        "{store}"
    );

    // a file imported for what it does when it loads
    write(&ws, "web/setup.ts", "export const ready = true;\n");
    write(&ws, "web/main.ts", "import './setup';\n");
    assert_eq!(uses(&ws, "web/main.ts"), [link("web/setup.ts", &[], 1)]);
    write(&ws, "py/store.py", "def save_item():\n    pass\n");
    write(&ws, "py/main.py", "import store\n");
    assert_eq!(uses(&ws, "py/main.py"), [link("py/store.py", &[], 1)]);
}

#[test]
fn an_import_that_leads_out_of_the_project_links_nothing() {
    let (_guard, ws) = places();
    // each name here is one a single file of the project defines, and the
    // file that uses it says it is from somewhere else
    write(&ws, "src/lib.rs", "pub mod reader;\npub mod user;\n");
    write(&ws, "src/reader.rs", "pub fn read() {}\npub fn json() {}\n");
    write(
        &ws,
        "src/user.rs",
        "use std::fs;\n\npub fn run() {\n    let _ = fs::read(\"x\");\n    let _ = serde_json::json!({});\n}\n",
    );
    assert!(uses(&ws, "src/user.rs").is_empty());
    let reader = topo(&ctx(&ws), json!({"file": "src/reader.rs"})).unwrap();
    assert!(reader.contains("Used by: no other file."), "{reader}");

    write(
        &ws,
        "py/load.py",
        "def load(path):\n    pass\n\ndef dumps(x):\n    pass\n\ndef join(a, b):\n    pass\n",
    );
    write(
        &ws,
        "py/user.py",
        "import json\nfrom os.path import join\n\ndef run(f):\n    json.load(f)\n    join('a', 'b')\n    return json.dumps({})\n",
    );
    assert!(uses(&ws, "py/user.py").is_empty());

    write(&ws, "web/chunk.ts", "export function chunk() {}\n");
    write(&ws, "web/missing.ts", "export function missing() {}\n");
    write(
        &ws,
        "web/package.json",
        "{ \"dependencies\": { \"lodash\": \"^4\" } }\n",
    );
    // a package the project says it depends on, and a file that is not there
    write(
        &ws,
        "web/user.ts",
        "import { chunk } from 'lodash';\nimport { missing } from './gone';\n\nchunk([1], 1);\nmissing();\n",
    );
    assert!(uses(&ws, "web/user.ts").is_empty());

    write(&ws, "go/go.mod", "module example.com/shop\n");
    write(&ws, "go/text/join.go", "package text\n\nfunc Join() {}\n");
    write(
        &ws,
        "go/cmd/main.go",
        "package main\n\nimport \"strings\"\n\nfunc main() {\n\tstrings.Join(nil, \"\")\n}\n",
    );
    assert!(uses(&ws, "go/cmd/main.go").is_empty());
}

#[test]
fn a_name_handed_on_links_to_the_file_that_defines_it() {
    let (_guard, ws) = places();
    write(&ws, "src/lib.rs", "pub mod shop;\npub mod user;\n");
    write(
        &ws,
        "src/shop/mod.rs",
        "mod store;\npub use store::save_item;\n",
    );
    write(&ws, "src/shop/store.rs", "pub fn save_item() {}\n");
    write(
        &ws,
        "src/user.rs",
        "use crate::shop::save_item;\n\npub fn run() {\n    save_item();\n}\n",
    );
    assert_eq!(
        uses(&ws, "src/user.rs"),
        [
            link("src/shop/mod.rs", &[], 1),
            link("src/shop/store.rs", &["save_item"], 1)
        ]
    );

    // by name, and with all the rest
    write(
        &ws,
        "web/index.ts",
        "export { saveItem } from './store';\nexport * from './more';\n",
    );
    write(&ws, "web/store.ts", "export function saveItem() {}\n");
    write(&ws, "web/more.ts", "export function loadItem() {}\n");
    write(
        &ws,
        "web/user.ts",
        "import { saveItem, loadItem } from './index';\n\nsaveItem();\nloadItem();\n",
    );
    assert_eq!(
        uses(&ws, "web/user.ts"),
        [
            link("web/index.ts", &[], 1),
            link("web/more.ts", &["loadItem"], 1),
            link("web/store.ts", &["saveItem"], 1)
        ]
    );

    write(&ws, "py/pkg/__init__.py", "from .store import save_item\n");
    write(&ws, "py/pkg/store.py", "def save_item():\n    pass\n");
    write(
        &ws,
        "py/main.py",
        "from pkg import save_item\n\nsave_item()\n",
    );
    assert_eq!(
        uses(&ws, "py/main.py"),
        [
            link("py/pkg/__init__.py", &[], 1),
            link("py/pkg/store.py", &["save_item"], 1)
        ]
    );
}

#[test]
fn a_rust_module_taken_whole_gives_its_names_and_not_what_it_has_from_outside() {
    let (_guard, ws) = places();
    write(
        &ws,
        "src/lib.rs",
        "use serde_json::Value;\nmod child;\nmod value;\nstruct Gate;\npub fn top() {}\n",
    );
    // the only `Value` the project defines: not the one `lib.rs` imports
    write(&ws, "src/value.rs", "pub struct Value;\n");
    write(
        &ws,
        "src/child.rs",
        "use super::*;\n\npub fn go(v: Value) -> Gate {\n    top();\n    Gate\n}\n",
    );
    // `Gate` is kept from other files, and given to the module that asks
    assert_eq!(
        uses(&ws, "src/child.rs"),
        [link("src/lib.rs", &["Gate", "top"], 1)]
    );

    // inside a module written out in the file, `super` is the file itself
    write(
        &ws,
        "src/thing.rs",
        "pub fn work() {}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn it_works() {\n        work();\n    }\n}\n",
    );
    assert!(uses(&ws, "src/thing.rs").is_empty());
}

#[test]
fn a_name_a_file_binds_itself_is_not_another_files() {
    let (_guard, ws) = places();
    write(&ws, "src/picker.rs", "pub fn pick() {}\n");
    write(
        &ws,
        "src/user.rs",
        "pub fn run(table: fn(u32)) {\n    let pick = table;\n    pick(1);\n}\n",
    );
    assert!(uses(&ws, "src/user.rs").is_empty());
    // called on a type, it is that type's
    write(&ws, "src/reader.rs", "pub fn read() {}\n");
    write(
        &ws,
        "src/log.rs",
        "pub struct Log;\nimpl Log {\n    pub fn read() {}\n}\npub fn all() {\n    Log::read();\n}\n",
    );
    assert!(uses(&ws, "src/log.rs").is_empty());

    // what a function is handed is its own too
    write(&ws, "src/each.rs", "pub fn each() {}\npub fn step() {}\n");
    write(
        &ws,
        "src/handed.rs",
        "pub fn run(step: fn(u32), v: Vec<u32>) {\n    step(1);\n    v.iter().for_each(|each| each());\n}\n",
    );
    assert!(uses(&ws, "src/handed.rs").is_empty());

    write(
        &ws,
        "py/count.py",
        "def count(xs):\n    pass\n\ndef handler():\n    pass\n\ndef item():\n    pass\n",
    );
    write(
        &ws,
        "py/user.py",
        "def run(kinds, handler):\n    count = len(kinds)\n    handler()\n    return [item() for item in kinds], count\n",
    );
    assert!(uses(&ws, "py/user.py").is_empty());

    write(
        &ws,
        "web/errors.ts",
        "export function onError() {}\nexport function reload() {}\nexport function warn() {}\n",
    );
    write(
        &ws,
        "web/user.ts",
        "export function run(onError: () => void, list: number[]) {\n  const { reload } = useThing();\n  onError();\n  reload();\n  list.forEach((warn) => warn());\n}\n",
    );
    assert!(uses(&ws, "web/user.ts").is_empty());
}

#[test]
fn what_a_script_module_does_not_export_is_its_own() {
    let (_guard, ws) = places();
    write(
        &ws,
        "web/routing.ts",
        "const bigint = (v: unknown) => v;\nfunction hidden() {}\nfunction listed() {}\nexport function route() {\n  return bigint(1);\n}\nexport { listed };\n",
    );
    // no import: only what the module gives can be meant
    write(
        &ws,
        "web/other.ts",
        "export function f(x: number) {\n  hidden();\n  listed();\n  return bigint(x);\n}\n",
    );
    assert_eq!(
        uses(&ws, "web/other.ts"),
        [link("web/routing.ts", &["listed"], 0)]
    );
    // the browser's own `fetch`, not the one a test keeps to itself
    write(
        &ws,
        "web/mock.test.ts",
        "import { f } from './other';\nconst fetch = () => f(1);\nfetch();\n",
    );
    write(
        &ws,
        "web/api.ts",
        "export async function load() {\n  return fetch('/x');\n}\n",
    );
    assert!(uses(&ws, "web/api.ts").is_empty());

    write(
        &ws,
        "cjs/lib.js",
        "function kept() {}\nfunction given() {}\nmodule.exports = { given };\n",
    );
    write(
        &ws,
        "cjs/user.js",
        "const path = require('path');\nkept();\ngiven();\n",
    );
    assert_eq!(
        uses(&ws, "cjs/user.js"),
        [link("cjs/lib.js", &["given"], 0)]
    );

    // files a page loads one after the other share every name
    write(&ws, "site/a.js", "function showMenu() {}\n");
    write(&ws, "site/b.js", "showMenu();\n");
    assert_eq!(
        uses(&ws, "site/b.js"),
        [link("site/a.js", &["showMenu"], 0)]
    );
}

#[test]
fn code_written_in_a_string_or_a_comment_imports_nothing() {
    let rust = "\
// use crate::gone::thing;
/* use crate::also::gone; */
use crate::store::{self, save_item as keep, Item};
use super::*;
fn fixture() -> &'static str {
    r#\"use crate::fixture::inside;\"#
}
fn other<'a>(x: &'a str) -> char {
    let _ = \"crate::quoted::path\";
    '\\''
}
";
    let read = tags(Lang::Rust, rust.as_bytes()).imports;
    let from: Vec<&str> = read.iter().map(|import| import.from.as_str()).collect();
    assert_eq!(
        from,
        [
            "crate::store",
            "crate::store::Item",
            "crate::store::save_item",
            "super"
        ],
        "{read:?}"
    );
    assert_eq!(read[0].names, ["store"]);
    assert_eq!(read[2].names, ["keep", "save_item"]);
    assert!(read[3].whole && read[3].names.is_empty());

    let python = "\
\"\"\"
from docs import example
\"\"\"
# import commented
from .store import (
    save_item,
    load_item as load,
)
import os.path, numpy as np
";
    let read = tags(Lang::Python, python.as_bytes()).imports;
    let from: Vec<&str> = read.iter().map(|import| import.from.as_str()).collect();
    assert_eq!(from, [".store", "numpy", "os.path"], "{read:?}");
    assert_eq!(read[0].names, ["load", "load_item", "save_item"]);
    assert_eq!(read[1].names, ["np"]);
    assert_eq!(read[2].names, ["os", "path"]);
}

#[test]
fn an_import_counts_more_in_the_ranking_than_a_name_and_a_name_more_than_a_guess() {
    let (_guard, ws) = places();
    write(&ws, "src/imp.rs", "pub fn proven_fn() {}\n");
    write(&ws, "src/inf.rs", "pub fn inferred_fn() {}\n");
    write(&ws, "src/amb1.rs", "pub fn either_fn() {}\n");
    write(&ws, "src/amb2.rs", "pub fn either_fn() {}\n");
    write(&ws, "src/zlone.rs", "pub fn lonely() {}\n");
    write(
        &ws,
        "src/user.rs",
        "use crate::imp::proven_fn;\n\npub fn run() {\n    proven_fn();\n    inferred_fn();\n    either_fn();\n}\n",
    );
    let map = Map::build(&ctx(&ws)).unwrap();
    assert_eq!(
        map.ranked(),
        [
            "src/imp.rs",
            "src/inf.rs",
            "src/amb1.rs",
            "src/amb2.rs",
            "src/user.rs",
            "src/zlone.rs"
        ]
    );
    // the guess ranks its files and says nothing of them
    assert_eq!(
        uses(&ws, "src/user.rs"),
        [
            link("src/imp.rs", &["proven_fn"], 1),
            link("src/inf.rs", &["inferred_fn"], 0)
        ]
    );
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
    // a key or gateway of the machine running the tests never reaches a run
    command
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL");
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
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_BASE_URL")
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
    for &(from, to, kind) in &graph.edges {
        assert!(from < paths.len() && to < paths.len() && from != to);
        // no file here imports another: each link is by a name only one defines
        assert_eq!(kind, 0);
    }
    let mut edges = graph.edges.clone();
    edges.sort();
    edges.dedup();
    assert_eq!(edges.len(), graph.edges.len(), "no link twice");
    // a link runs from the file that uses a name to the one that defines it
    let linked = |from: &str, to: &str| graph.edges.contains(&(at(from), at(to), 0));
    assert!(linked("src/a.rs", "src/zcore.rs"));
    assert!(linked("src/a.rs", "src/mid.rs"));
    assert!(linked("src/mid.rs", "src/zcore.rs"));
    assert!(!linked("src/zcore.rs", "src/a.rs"));
    let core = &graph.nodes[at("src/zcore.rs")];
    assert_eq!((core.used_by, core.uses, core.defs), (4, 0, 1));
    assert_eq!(
        (core.lang, core.names.as_slice()),
        ("Rust", &["shared_helper".to_string()][..])
    );
    let user = &graph.nodes[at("src/a.rs")];
    assert_eq!((user.used_by, user.uses, user.defs), (0, 2, 1));
    assert!(graph.nodes.iter().all(|node| !node.recent));

    // fewer asked for: the best of them, and only the links among those
    let few = map.graph(2);
    let shown: Vec<&str> = few.nodes.iter().map(|node| node.path.as_str()).collect();
    assert_eq!(shown, ["src/zcore.rs", "src/mid.rs"]);
    assert_eq!(few.edges, vec![(1, 0, 0)]);
    // what a file's counts say still covers the files not shown
    assert_eq!(few.nodes[0].used_by, 4);
    assert_eq!(few.files, 6);

    // as the app is given it
    let json = serde_json::to_value(&few).unwrap();
    assert_eq!(json["edges"], json!([[1, 0, 0]]));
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
    assert_eq!(
        keys,
        ["defs", "lang", "names", "path", "rank", "recent", "used_by", "uses"]
    );
    assert_eq!(json["nodes"][0]["lang"], "Rust");
    assert_eq!(json["nodes"][0]["names"], json!(["shared_helper"]));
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
    // the three kept, and every link among them: none to a file that was cut
    let mut links: Vec<(&str, &str)> = graph
        .edges
        .iter()
        .map(|&(from, to, _)| {
            (
                graph.nodes[from].path.as_str(),
                graph.nodes[to].path.as_str(),
            )
        })
        .collect();
    links.sort();
    assert_eq!(
        links,
        [
            ("src/a.rs", "src/mid.rs"),
            ("src/a.rs", "src/zcore.rs"),
            ("src/mid.rs", "src/zcore.rs"),
        ]
    );
    // what a kept file's counts say is of the map as it was cut
    let core = &graph.nodes[0];
    assert_eq!((core.path.as_str(), core.used_by), ("src/zcore.rs", 2));
}

/// `a` and `b` use `mid`, `mid` uses `core`, `a` uses `core` too, and one
/// file stands apart. Every link is an import.
fn chained_project() -> (TempDir, PathBuf) {
    let (guard, ws) = places();
    write(
        &ws,
        "src/core.rs",
        "pub struct Item;\npub fn save_item() {}\nfn kept() {}\n",
    );
    write(
        &ws,
        "src/mid.rs",
        "use crate::core::save_item;\n\npub fn middle() {\n    save_item();\n}\n",
    );
    write(
        &ws,
        "src/a.rs",
        "use crate::core::Item;\nuse crate::mid::middle;\n\npub fn a_user(_: Item) {\n    middle();\n}\n",
    );
    write(
        &ws,
        "src/b.rs",
        "use crate::mid::middle;\n\npub fn b_user() {\n    middle();\n}\n",
    );
    write(&ws, "src/alone.rs", "pub fn lonely_one() {}\n");
    (guard, ws)
}

#[test]
fn the_graph_says_which_links_an_import_proves() {
    let (_guard, ws) = chained_project();
    write(
        &ws,
        "src/guess.rs",
        "pub fn guesser() {\n    lonely_one();\n}\n",
    );
    let graph = Map::build(&ctx(&ws)).unwrap().graph(300);
    let at = |path: &str| graph.nodes.iter().position(|n| n.path == path).unwrap();
    let mut links: Vec<(&str, &str, u8)> = graph
        .edges
        .iter()
        .map(|&(from, to, kind)| {
            (
                graph.nodes[from].path.as_str(),
                graph.nodes[to].path.as_str(),
                kind,
            )
        })
        .collect();
    links.sort();
    assert_eq!(
        links,
        [
            ("src/a.rs", "src/core.rs", 1),
            ("src/a.rs", "src/mid.rs", 1),
            ("src/b.rs", "src/mid.rs", 1),
            ("src/guess.rs", "src/alone.rs", 0),
            ("src/mid.rs", "src/core.rs", 1),
        ]
    );
    // the names a file is found by: the definitions others use first
    assert_eq!(
        graph.nodes[at("src/core.rs")].names,
        ["Item", "save_item", "kept"]
    );
    let json = serde_json::to_value(&graph).unwrap();
    assert!(json["edges"].as_array().unwrap().contains(&json!([
        at("src/mid.rs"),
        at("src/core.rs"),
        1
    ])));
}

#[test]
fn the_facts_of_a_file_are_what_it_defines_uses_and_is_used_by() {
    let (_guard, ws) = chained_project();
    let ctx = ctx(&ws);
    let core = ibexx::topo::file_facts(&ctx, "src/core.rs").unwrap();
    assert_eq!(
        (
            core.path.as_str(),
            core.lang,
            core.place,
            core.files,
            core.recent
        ),
        ("src/core.rs", "Rust", 1, 5, false)
    );
    let defines: Vec<(&str, &str, u32)> = core
        .defines
        .iter()
        .map(|def| (def.name.as_str(), def.kind.as_str(), def.line))
        .collect();
    // what others use first, then in the order of the file
    assert_eq!(
        defines,
        [
            ("Item", "class", 1),
            ("save_item", "function", 2),
            ("kept", "function", 3)
        ]
    );
    assert!(core.uses.is_empty());
    let used_by: Vec<(&str, Vec<&str>, u8)> = core
        .used_by
        .iter()
        .map(|link| {
            (
                link.path.as_str(),
                link.names.iter().map(String::as_str).collect(),
                link.kind,
            )
        })
        .collect();
    // the best ranked first
    assert_eq!(
        used_by,
        [
            ("src/mid.rs", vec!["save_item"], 1),
            ("src/a.rs", vec!["Item"], 1)
        ]
    );
    assert_eq!((core.uses_count, core.used_by_count, core.reach), (0, 2, 3));
    assert!(core.changes_with.is_empty(), "no repository, no history");

    let a = ibexx::topo::file_facts(&ctx, "src/a.rs").unwrap();
    let uses: Vec<&str> = a.uses.iter().map(|link| link.path.as_str()).collect();
    assert_eq!(uses, ["src/core.rs", "src/mid.rs"]);
    assert_eq!((a.uses_count, a.used_by_count, a.reach), (2, 0, 0));
    assert!(a.place > 2, "{}", a.place);
    // a path as Windows writes it, or with a leading `./`, is the same file
    let same = ibexx::topo::file_facts(&ctx, ".\\src\\a.rs").unwrap();
    assert_eq!(same, a);

    // as the app is given it
    let json = serde_json::to_value(&core).unwrap();
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "changes_with",
            "defines",
            "defines_count",
            "files",
            "lang",
            "path",
            "place",
            "reach",
            "recent",
            "used_by",
            "used_by_count",
            "uses",
            "uses_count"
        ]
    );
    assert_eq!(
        json["used_by"][0],
        json!({"path": "src/mid.rs", "names": ["save_item"], "kind": 1})
    );
    assert_eq!(
        json["defines"][0],
        json!({"name": "Item", "kind": "class", "line": 1})
    );

    // a file that is not in the map is said so, in a sentence
    let gone = ibexx::topo::file_facts(&ctx, "src/gone.rs").unwrap_err();
    assert!(
        gone.to_string()
            .starts_with("src/gone.rs is not in the map:"),
        "{gone}"
    );
    let prose = ibexx::topo::file_facts(&ctx, "README.md").unwrap_err();
    assert!(
        prose
            .to_string()
            .starts_with("README.md is not in a language the map reads:"),
        "{prose}"
    );
}

#[test]
fn the_facts_of_a_file_list_at_most_forty_links_and_count_them_all() {
    let (_guard, ws) = places();
    write(&ws, "src/core.rs", "pub fn save_item() {}\n");
    for n in 0..45 {
        write(
            &ws,
            &format!("src/u{n}.rs"),
            &format!("use crate::core::save_item;\n\npub fn f{n}() {{\n    save_item();\n}}\n"),
        );
    }
    let core = ibexx::topo::file_facts(&ctx(&ws), "src/core.rs").unwrap();
    assert_eq!(
        (core.used_by.len(), core.used_by_count, core.reach),
        (40, 45, 45)
    );
    assert_eq!((core.defines.len(), core.defines_count), (1, 1));
    // and at most forty of what it defines, with how many there are
    let many: String = (0..45)
        .map(|n| format!("pub fn made_{n}() {{}}\n"))
        .collect();
    write(&ws, "src/many.rs", &many);
    let many = ibexx::topo::file_facts(&ctx(&ws), "src/many.rs").unwrap();
    assert_eq!((many.defines.len(), many.defines_count), (40, 45));
    assert_eq!(
        serde_json::to_value(&many).unwrap()["defines_count"],
        json!(45)
    );
}

#[test]
fn the_facts_of_a_file_name_what_changes_with_it_and_keep_out_a_hidden_file() {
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
        git(&ws, &["commit", "-qam", "together"]);
        // a file that changes by itself: with it, changing together says something
        write(&ws, "src/c.rs", &format!("pub fn c() {{}}\n// {round}\n"));
        git(&ws, &["commit", "-qam", "c alone"]);
    }
    let with = |ctx: &ToolCtx| -> Vec<(String, u32)> {
        ibexx::topo::file_facts(ctx, "src/a.rs")
            .unwrap()
            .changes_with
            .into_iter()
            .map(|together| (together.path, together.times))
            .collect()
    };
    assert_eq!(
        with(&ctx(&ws)),
        [("holdout/h.rs".to_string(), 4), ("src/b.rs".to_string(), 4)]
    );
    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    assert_eq!(
        with(&ctx(&ws).with_rules(rules)),
        [("src/b.rs".to_string(), 4)]
    );
}

#[test]
fn a_trace_is_the_shortest_chain_of_links_one_way_or_the_other() {
    let (_guard, ws) = chained_project();
    let ctx = ctx(&ws);
    let trace = |from: &str, to: &str| {
        let found = ibexx::topo::trace(&ctx, from, to).unwrap();
        (found.hops, found.way)
    };
    let hops = |paths: &[&str]| -> Vec<String> { paths.iter().map(|p| p.to_string()).collect() };
    // each file uses the next
    assert_eq!(
        trace("src/b.rs", "src/core.rs"),
        (hops(&["src/b.rs", "src/mid.rs", "src/core.rs"]), "uses")
    );
    // the short way, not the one through `mid`
    assert_eq!(
        trace("src/a.rs", "src/core.rs"),
        (hops(&["src/a.rs", "src/core.rs"]), "uses")
    );
    // no chain that way: the other, told from the file asked from
    assert_eq!(
        trace("src/core.rs", "src/b.rs"),
        (hops(&["src/core.rs", "src/mid.rs", "src/b.rs"]), "used_by")
    );
    // neither uses the other, through any number of files
    assert_eq!(trace("src/a.rs", "src/b.rs"), (Vec::new(), ""));
    assert_eq!(trace("src/alone.rs", "src/core.rs"), (Vec::new(), ""));
    assert_eq!(trace("src/a.rs", "src/a.rs"), (hops(&["src/a.rs"]), "uses"));
    let gone = ibexx::topo::trace(&ctx, "src/a.rs", "src/gone.rs").unwrap_err();
    assert!(
        gone.to_string()
            .starts_with("src/gone.rs is not in the map:"),
        "{gone}"
    );

    let json = serde_json::to_value(ibexx::topo::trace(&ctx, "src/b.rs", "src/core.rs").unwrap());
    assert_eq!(
        json.unwrap(),
        json!({"hops": ["src/b.rs", "src/mid.rs", "src/core.rs"], "way": "uses"})
    );
}

#[test]
fn a_change_reaches_the_files_that_use_a_file_ring_after_ring() {
    let (_guard, ws) = chained_project();
    let ctx = ctx(&ws);
    let core = ibexx::topo::reached(&ctx, "src/core.rs").unwrap();
    // those that use it, the best ranked first, then those that use them
    assert_eq!(
        core.rings,
        [
            vec!["src/mid.rs".to_string(), "src/a.rs".to_string()],
            vec!["src/b.rs".to_string()]
        ]
    );
    assert_eq!(core.all, 3);
    let alone = ibexx::topo::reached(&ctx, "src/alone.rs").unwrap();
    assert_eq!((alone.rings.len(), alone.all), (0, 0));
    assert_eq!(
        serde_json::to_value(&core).unwrap(),
        json!({"rings": [["src/mid.rs", "src/a.rs"], ["src/b.rs"]], "counts": [2, 1], "all": 3})
    );
    assert!(ibexx::topo::reached(&ctx, "src/gone.rs").is_err());

    // four rings at most, sixty files a ring, and all of them counted
    write(&ws, "deep/f0.rs", "pub fn step0() {}\n");
    for n in 1..7 {
        write(
            &ws,
            &format!("deep/f{n}.rs"),
            &format!(
                "use crate::f{}::step{};\n\npub fn step{n}() {{\n    step{}();\n}}\n",
                n - 1,
                n - 1,
                n - 1
            ),
        );
    }
    for n in 0..70 {
        write(
            &ws,
            &format!("deep/u{n}.rs"),
            &format!("use crate::f0::step0;\n\npub fn user{n}() {{\n    step0();\n}}\n"),
        );
    }
    let deep = ibexx::topo::reached(&ctx, "deep/f0.rs").unwrap();
    let sizes: Vec<usize> = deep.rings.iter().map(Vec::len).collect();
    assert_eq!(sizes, [60, 1, 1, 1]);
    // how many files each ring has, the ones past the sixty listed among them
    assert_eq!(deep.counts, [71, 1, 1, 1]);
    assert_eq!(deep.rings[0][0], "deep/f1.rs", "the best ranked first");
    assert_eq!(deep.all, 76);
}

#[test]
fn a_use_nested_deeper_than_any_code_is_read_and_not_followed_to_the_bottom() {
    // read to its bottom, the stack ran out and took the whole program with
    // it, and the next map of the same folder too. a file this deep is
    // stopped by the count of open brackets, before its `use` is looked at:
    // the tree's own limit is checked below, and in `imports.rs`
    let deep = format!("use {}{};\n", "{".repeat(16_000), "}".repeat(16_000));
    let read = tags(Lang::Rust, deep.as_bytes());
    assert!(read.imports.is_empty(), "{:?}", read.imports);
    // a tree nested past what a `use` is read to, in a file that is read:
    // what is nearer than that is taken, what is deeper is left
    let past = format!(
        "use a::{{near, {}far{}}};\n",
        "c::{".repeat(30),
        "}".repeat(30)
    );
    let read = tags(Lang::Rust, past.as_bytes());
    let from: Vec<&str> = read
        .imports
        .iter()
        .map(|import| import.from.as_str())
        .collect();
    assert_eq!(from, ["a::near"], "{:?}", read.imports);
    // a file nested past what code is, in any language, is not read at all:
    // the grammar would be minutes on it. it is in the map, and says nothing
    let began = std::time::Instant::now();
    let deeper = format!(
        "fn kept() {{}}\nuse {}{};\n",
        "{".repeat(100_000),
        "}".repeat(100_000)
    );
    assert_eq!(
        tags(Lang::Rust, deeper.as_bytes()),
        ibexx::topo::Tags::default()
    );
    let calls = format!(
        "def kept():\n    pass\n\nx = {}1{}\n",
        "(".repeat(100_000),
        ")".repeat(100_000)
    );
    assert_eq!(
        tags(Lang::Python, calls.as_bytes()),
        ibexx::topo::Tags::default()
    );
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "{:?}",
        began.elapsed()
    );
    // nested as deep as generated code may be, it is read
    let nested = format!(
        "pub fn kept() {{ let x = {}1{}; }}\n",
        "(".repeat(500),
        ")".repeat(500)
    );
    assert_eq!(tags(Lang::Rust, nested.as_bytes()).defs.len(), 1);
    // a tree as deep as code is written is read whole
    let real = tags(
        Lang::Rust,
        b"use a::{b::{c::{d::{e::{f, g as h}}}}, i};\n\nfn run() { f(); h(); i(); }\n",
    );
    let from: Vec<&str> = real
        .imports
        .iter()
        .map(|import| import.from.as_str())
        .collect();
    assert_eq!(from, ["a::b::c::d::e::f", "a::b::c::d::e::g", "a::i"]);
}

#[test]
fn a_python_list_of_imports_that_is_never_closed_ends_with_its_line() {
    let read = tags(
        Lang::Python,
        b"from a import (\nfrom b import c\nfrom d import (e,\n    f as g)\nfrom h import i, \\\n    j\n\nc()\ne()\ng()\ni()\nj()\n",
    );
    let brought: Vec<(&str, Vec<&str>)> = read
        .imports
        .iter()
        .map(|import| {
            (
                import.from.as_str(),
                import.names.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    // the list closed two lines down belongs to `d`, not to the `a` above it
    assert_eq!(
        brought,
        [
            ("a", vec![]),
            ("b", vec!["c"]),
            ("d", vec!["e", "f", "g"]),
            ("h", vec!["i", "j"])
        ]
    );
}

#[test]
fn a_go_import_outside_the_files_module_leads_to_no_folder_of_the_project() {
    let (_guard, ws) = places();
    write(&ws, "go/go.mod", "module example.com/shop\n\ngo 1.22\n");
    // folders named as Go's library and as someone else's module are
    write(
        &ws,
        "go/strings/join.go",
        "package strings\n\nfunc Join() {}\n",
    );
    write(
        &ws,
        "go/util/text/wrap.go",
        "package text\n\nfunc Wrap() {}\n",
    );
    write(
        &ws,
        "go/cmd/main.go",
        "package main\n\nimport (\n\t\"strings\"\n\t\"github.com/acme/util/text\"\n)\n\nfunc main() {\n\tstrings.Join(nil, \"\")\n\ttext.Wrap()\n}\n",
    );
    assert!(uses(&ws, "go/cmd/main.go").is_empty());
    // by the module's own path it is the project's
    write(
        &ws,
        "go/cmd/own.go",
        "package main\n\nimport \"example.com/shop/util/text\"\n\nfunc own() {\n\ttext.Wrap()\n}\n",
    );
    assert_eq!(
        uses(&ws, "go/cmd/own.go"),
        [link("go/util/text/wrap.go", &["Wrap"], 1)]
    );
    // with no `go.mod` above a file, a path of two parts is trusted to name
    // a folder, and a single name is Go's own
    write(
        &ws,
        "old/fmt/print.go",
        "package fmt\n\nfunc Println() {}\n",
    );
    write(
        &ws,
        "old/util/text/wrap.go",
        "package text\n\nfunc Fold() {}\n",
    );
    write(
        &ws,
        "old/cmd/main.go",
        "package main\n\nimport (\n\t\"fmt\"\n\t\"example.org/x/util/text\"\n)\n\nfunc main() {\n\tfmt.Println()\n\ttext.Fold()\n}\n",
    );
    assert_eq!(
        uses(&ws, "old/cmd/main.go"),
        [link("old/util/text/wrap.go", &["Fold"], 1)]
    );
}

#[test]
fn a_project_package_named_as_one_of_pythons_own_is_the_projects_where_the_module_is_in_it() {
    let (_guard, ws) = places();
    // an app named `profile`, as Python's own profiler is. Python looks in
    // the project first, and the module asked for is there
    write(&ws, "profile/__init__.py", "LABEL = 'profile'\n");
    write(&ws, "profile/models.py", "class Profile:\n    pass\n");
    write(
        &ws,
        "shop/views.py",
        "from profile.models import Profile\n\ndef show():\n    return Profile()\n",
    );
    assert_eq!(
        uses(&ws, "shop/views.py"),
        [link("profile/models.py", &["Profile"], 1)]
    );
    // and a module of it taken by its name
    write(
        &ws,
        "shop/admin.py",
        "from profile import models\n\ndef show():\n    return models.Profile()\n",
    );
    let admin = uses(&ws, "shop/admin.py");
    assert_eq!(admin.len(), 1, "{admin:?}");
    assert_eq!(admin[0].0, "profile/models.py");
    // a module the project's package does not have is Python's own
    write(&ws, "email/__init__.py", "LABEL = 'email'\n");
    write(&ws, "email/send.py", "def send():\n    pass\n");
    write(
        &ws,
        "shop/mail.py",
        "from email.utils import formatdate\n\ndef stamp():\n    return formatdate()\n",
    );
    assert!(uses(&ws, "shop/mail.py").is_empty());
    // and so is the bare name: `import profile` is the profiler
    write(
        &ws,
        "shop/slow.py",
        "import profile\n\ndef time_it():\n    profile.run('show()')\n",
    );
    assert!(uses(&ws, "shop/slow.py").is_empty());

    // the package in a folder of the project, not at its top: Python finds
    // it from where the importing file is, upward
    let (_guard, ws) = places();
    write(&ws, "backend/profile/__init__.py", "LABEL = 'profile'\n");
    write(
        &ws,
        "backend/profile/models.py",
        "class Member:\n    pass\n",
    );
    write(
        &ws,
        "backend/profile/views.py",
        "from profile.models import Member\n\ndef show():\n    return Member()\n",
    );
    assert_eq!(
        uses(&ws, "backend/profile/views.py"),
        [link("backend/profile/models.py", &["Member"], 1)]
    );
    write(
        &ws,
        "backend/shop/admin.py",
        "from profile import models\n\ndef show():\n    return models.Member()\n",
    );
    let admin = uses(&ws, "backend/shop/admin.py");
    assert_eq!(admin.len(), 1, "{admin:?}");
    assert_eq!(admin[0].0, "backend/profile/models.py");
    // a file of another part of the project does not reach it: no folder
    // above that file holds the package
    write(
        &ws,
        "tools/report.py",
        "from profile.models import Member\n\ndef show():\n    return Member()\n",
    );
    assert!(uses(&ws, "tools/report.py").is_empty());
}

#[test]
fn a_python_import_of_its_own_library_or_of_a_package_not_in_reach_leads_to_no_file() {
    let (_guard, ws) = places();
    // a file named as a module of Python's library is
    write(&ws, "app/logging.py", "def getLogger():\n    pass\n");
    write(
        &ws,
        "app/views.py",
        "import logging\n\ndef run():\n    logging.getLogger()\n",
    );
    assert!(uses(&ws, "app/views.py").is_empty());
    // a file named as someone else's package is, in a folder Python does not
    // look in from the file that imports
    write(&ws, "proj/proj/celery.py", "def shared_task():\n    pass\n");
    write(
        &ws,
        "proj/app/tasks.py",
        "from celery import shared_task\n\nshared_task()\n",
    );
    assert!(uses(&ws, "proj/app/tasks.py").is_empty());
    // from the file's folder up, and in a `src` beside any of those
    write(&ws, "settings.py", "def load_settings():\n    pass\n");
    write(&ws, "src/shop/store.py", "def save_item():\n    pass\n");
    write(
        &ws,
        "tests/unit/test_store.py",
        "import settings\nfrom shop.store import save_item\n\nsettings.load_settings()\nsave_item()\n",
    );
    assert_eq!(
        uses(&ws, "tests/unit/test_store.py"),
        [
            link("settings.py", &["load_settings"], 1),
            link("src/shop/store.py", &["save_item"], 1)
        ]
    );
    // a path of two parts is looked for anywhere, where one file ends with it
    write(
        &ws,
        "libs/core/billing/invoice.py",
        "def total():\n    pass\n",
    );
    write(
        &ws,
        "tools/report.py",
        "from billing.invoice import total\n\ntotal()\n",
    );
    assert_eq!(
        uses(&ws, "tools/report.py"),
        [link("libs/core/billing/invoice.py", &["total"], 1)]
    );
}

#[test]
fn a_ruby_require_leads_only_to_that_path_where_ruby_loads_from() {
    let (_guard, ws) = places();
    write(&ws, "lib/shop/logger.rb", "class ShopLog\nend\n");
    // Ruby's own `logger`, not the file that only ends as it does
    write(&ws, "lib/main.rb", "require \"logger\"\n");
    assert!(uses(&ws, "lib/main.rb").is_empty());
    write(
        &ws,
        "lib/other.rb",
        "require \"shop/logger\"\n\nShopLog.new\n",
    );
    assert_eq!(
        uses(&ws, "lib/other.rb"),
        [link("lib/shop/logger.rb", &["ShopLog"], 1)]
    );
    // a gem deeper in the project loads from its own `lib`
    write(&ws, "gems/tool/lib/tool/run.rb", "class ToolRun\nend\n");
    write(
        &ws,
        "gems/tool/bin/start.rb",
        "require \"tool/run\"\n\nToolRun.new\n",
    );
    assert_eq!(
        uses(&ws, "gems/tool/bin/start.rb"),
        [link("gems/tool/lib/tool/run.rb", &["ToolRun"], 1)]
    );
}

#[test]
fn a_rust_path_that_starts_with_someone_elses_crate_is_no_module_of_the_same_name() {
    let (_guard, ws) = places();
    write(
        &ws,
        "Cargo.toml",
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n\n[dependencies]\nhttp = \"1\"\n",
    );
    write(&ws, "src/lib.rs", "pub mod handlers;\npub mod http;\n");
    write(&ws, "src/http.rs", "pub struct StatusCode;\n");
    write(&ws, "src/handlers/mod.rs", "pub mod x;\n");
    write(
        &ws,
        "src/handlers/x.rs",
        "use http::StatusCode;\n\nmod inner;\n\npub fn run(_: StatusCode) {\n    inner::deep();\n}\n",
    );
    write(&ws, "src/handlers/x/inner.rs", "pub fn deep() {}\n");
    // the crate `http`, not `src/http.rs`. a child module is still the file's own
    assert_eq!(
        uses(&ws, "src/handlers/x.rs"),
        [link("src/handlers/x/inner.rs", &["deep"], 1)]
    );
    // in the crate's root the same name is its module
    write(
        &ws,
        "src/lib.rs",
        "pub mod handlers;\npub mod http;\n\npub fn ok(_: http::StatusCode) {}\n",
    );
    assert_eq!(
        uses(&ws, "src/lib.rs"),
        [link("src/http.rs", &["StatusCode"], 1)]
    );
}

#[test]
fn a_python_module_named_export_is_imported_like_any_other() {
    let (_guard, ws) = places();
    write(&ws, "py/export.py", "def run_export():\n    pass\n");
    write(
        &ws,
        "py/main.py",
        "import export\n\ndef main_only():\n    export.run_export()\n",
    );
    write(&ws, "py/other.py", "def go():\n    main_only()\n");
    assert_eq!(
        uses(&ws, "py/main.py"),
        [link("py/export.py", &["run_export"], 1)]
    );
    // and the file that imports it keeps none of its own names to itself
    assert_eq!(
        uses(&ws, "py/other.py"),
        [link("py/main.py", &["main_only"], 0)]
    );
}

#[test]
fn a_folder_named_tests_inside_a_crate_is_a_module_like_any_other() {
    let (_guard, ws) = places();
    write(
        &ws,
        "Cargo.toml",
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n",
    );
    write(&ws, "src/lib.rs", "mod tests;\npub fn open_shop() {}\n");
    write(&ws, "src/tests/mod.rs", "mod fixtures;\nmod foo;\n");
    write(&ws, "src/tests/fixtures.rs", "pub fn sample() {}\n");
    write(
        &ws,
        "src/tests/foo.rs",
        "use super::fixtures::sample;\n\nfn check() {\n    sample();\n}\n",
    );
    assert_eq!(
        uses(&ws, "src/tests/foo.rs"),
        [link("src/tests/fixtures.rs", &["sample"], 1)]
    );
    // beside the manifest, `tests` holds crates of their own: a file there
    // has its modules beside it, and the crate by its name
    write(&ws, "tests/common/mod.rs", "pub fn helper() {}\n");
    write(
        &ws,
        "tests/it.rs",
        "mod common;\n\nuse shop::open_shop;\n\nfn it() {\n    common::helper();\n    open_shop();\n}\n",
    );
    assert_eq!(
        uses(&ws, "tests/it.rs"),
        [
            link("src/lib.rs", &["open_shop"], 1),
            link("tests/common/mod.rs", &["helper"], 1)
        ]
    );
}

#[test]
fn a_crate_of_a_workspace_is_led_to_by_the_name_its_manifest_gives_it() {
    let (_guard, ws) = places();
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
    write(
        &ws,
        "crates/core/Cargo.toml",
        "[package]\nname = \"shop-core\"\nversion = \"0.1.0\"\n",
    );
    write(&ws, "crates/core/src/lib.rs", "pub mod store;\n");
    write(&ws, "crates/core/src/store.rs", "pub fn save_item() {}\n");
    write(
        &ws,
        "crates/app/Cargo.toml",
        "[package]\nname = \"shop-app\"\nversion = \"0.1.0\"\n",
    );
    write(&ws, "crates/app/src/store.rs", "pub fn save_item() {}\n");
    write(
        &ws,
        "crates/app/src/main.rs",
        "mod store;\n\nuse shop_core::store::save_item;\n\nfn main() {\n    save_item();\n}\n",
    );
    // the other crate's `store`, not the one beside the file
    assert_eq!(
        uses(&ws, "crates/app/src/main.rs"),
        [link("crates/core/src/store.rs", &["save_item"], 1)]
    );
    // the manifest is what says so: with the crate named otherwise, the
    // same line names no crate of the project
    write(
        &ws,
        "crates/core/Cargo.toml",
        "[package]\nname = \"shop-kernel\"\nversion = \"0.1.0\"\n",
    );
    assert!(uses(&ws, "crates/app/src/main.rs").is_empty());
}

#[test]
fn a_scripts_path_alias_is_followed_through_the_config_it_extends() {
    let (_guard, ws) = places();
    // the config that says where paths lead is in a folder of its own, not
    // above the file that imports: it is reached only through `extends`
    write(
        &ws,
        "config/tsconfig.base.json",
        "{\n  // kept apart, for every package\n  \"compilerOptions\": {\n    \"baseUrl\": \"../web\",\n    \"paths\": { \"@lib/*\": [\"src/lib/*\"], },\n  },\n}\n",
    );
    write(
        &ws,
        "web/tsconfig.json",
        "{ \"extends\": \"../config/tsconfig.base\" }\n",
    );
    write(
        &ws,
        "web/src/lib/store.ts",
        "export function saveItem() {}\n",
    );
    write(
        &ws,
        "web/src/other/store.ts",
        "export function saveItem() {}\n",
    );
    write(
        &ws,
        "web/src/app/shared.ts",
        "export function shared() {}\n",
    );
    write(
        &ws,
        "web/src/app/user.ts",
        "import { saveItem } from '@lib/store';\nimport { shared } from 'src/app/shared';\n\nsaveItem();\nshared();\n",
    );
    // `@lib/*` by the paths, `src/app/shared` from the base both say
    assert_eq!(
        uses(&ws, "web/src/app/user.ts"),
        [
            link("web/src/app/shared.ts", &["shared"], 1),
            link("web/src/lib/store.ts", &["saveItem"], 1)
        ]
    );
    // the config changed: the same import leads elsewhere in the next map
    write(
        &ws,
        "config/tsconfig.base.json",
        "{ \"compilerOptions\": { \"baseUrl\": \"../web\", \"paths\": { \"@lib/*\": [\"src/other/*\"] } } }\n",
    );
    assert_eq!(
        uses(&ws, "web/src/app/user.ts"),
        [
            link("web/src/app/shared.ts", &["shared"], 1),
            link("web/src/other/store.ts", &["saveItem"], 1)
        ]
    );
}

#[test]
fn a_script_config_that_extends_itself_over_and_over_is_followed_once() {
    let (_guard, ws) = places();
    // a config whose `extends` names itself three hundred times. each was
    // followed again at every step: three hundred to the fourth configs,
    // and the program died of it
    let itself = vec!["\"./tsconfig.json\""; 300].join(", ");
    write(
        &ws,
        "web/tsconfig.json",
        &format!("{{ \"extends\": [{itself}] }}\n"),
    );
    write(&ws, "web/page.ts", "export function page() {}\n");
    // and two that extend each other, each many times over. the one above
    // the file still says where its alias leads
    let base = vec!["\"./tsconfig.base.json\""; 60].join(", ");
    let back = vec!["\"./tsconfig.json\""; 60].join(", ");
    write(
        &ws,
        "app/tsconfig.json",
        &format!("{{ \"extends\": [{base}] }}\n"),
    );
    write(
        &ws,
        "app/tsconfig.base.json",
        &format!(
            "{{ \"extends\": [{back}], \"compilerOptions\": {{ \"paths\": {{ \"@lib/*\": [\"src/lib/*\"] }} }} }}\n"
        ),
    );
    write(
        &ws,
        "app/src/lib/store.ts",
        "export function saveItem() {}\n",
    );
    write(
        &ws,
        "app/src/other/store.ts",
        "export function saveItem() {}\n",
    );
    write(
        &ws,
        "app/src/user.ts",
        "import { saveItem } from '@lib/store';\n\nsaveItem();\n",
    );
    let began = std::time::Instant::now();
    assert_eq!(
        uses(&ws, "app/src/user.ts"),
        [link("app/src/lib/store.ts", &["saveItem"], 1)]
    );
    assert!(
        began.elapsed() < Duration::from_secs(30),
        "{:?}",
        began.elapsed()
    );
}

#[test]
fn a_bare_script_import_is_someone_elses_unless_it_may_be_an_alias() {
    let (_guard, ws) = places();
    // no `package.json` anywhere: an import map, Deno, a folder of static
    // files. a package is a package all the same, and a file of the project
    // that defines a name of its is not what was imported
    write(&ws, "static/util.js", "export function debounce() {}\n");
    write(
        &ws,
        "static/app.js",
        "import { debounce } from \"lodash-es\";\n\ndebounce();\n",
    );
    assert!(uses(&ws, "static/app.js").is_empty());
    write(&ws, "static/expect.js", "export function expect() {}\n");
    write(
        &ws,
        "static/spec.js",
        "import { expect } from \"@jest/globals\";\n\nexpect(1);\n",
    );
    assert!(uses(&ws, "static/spec.js").is_empty());
    // what may be an alias, and led to no file, leaves its name to link by
    // spelling: `@/`, `~/`, `#`
    write(&ws, "static/keep.js", "export function keepItem() {}\n");
    for (file, from) in [
        ("static/one.js", "@/lib/missing"),
        ("static/two.js", "~/lib/missing"),
        ("static/three.js", "#internal/missing"),
    ] {
        write(
            &ws,
            file,
            &format!("import {{ keepItem }} from \"{from}\";\n\nkeepItem();\n"),
        );
        assert_eq!(
            uses(&ws, file),
            [link("static/keep.js", &["keepItem"], 0)],
            "{from}"
        );
    }
    // and a pattern that a config above the file names
    write(
        &ws,
        "web/tsconfig.json",
        "{ \"compilerOptions\": { \"paths\": { \"lib/*\": [\"src/lib/*\"] } } }\n",
    );
    write(&ws, "web/hold.ts", "export function holdItem() {}\n");
    write(
        &ws,
        "web/user.ts",
        "import { holdItem } from 'lib/gone';\n\nholdItem();\n",
    );
    assert_eq!(
        uses(&ws, "web/user.ts"),
        [link("web/hold.ts", &["holdItem"], 0)]
    );
    // the same words where no config names them are a package
    write(
        &ws,
        "tools/user.ts",
        "import { holdItem } from 'lib/gone';\n\nholdItem();\n",
    );
    assert!(uses(&ws, "tools/user.ts").is_empty());
}

#[test]
fn a_scripts_import_is_someone_elses_only_where_node_or_a_package_file_says_so() {
    let (_guard, ws) = places();
    write(
        &ws,
        "web/package.json",
        "{ \"name\": \"shop-web\", \"dependencies\": { \"lodash\": \"^4\" }, \"devDependencies\": { \"@types/left-pad\": \"1\", \"@scope/kit\": \"1\" } }\n",
    );
    write(&ws, "web/a/chunk.ts", "export function chunk() {}\n");
    write(&ws, "web/a/join.ts", "export function join() {}\n");
    write(&ws, "web/a/pad.ts", "export function leftPad() {}\n");
    write(&ws, "web/a/kit.ts", "export function kitTool() {}\n");
    write(&ws, "web/a/read.ts", "export function readFileSync() {}\n");
    write(&ws, "web/a/keep.ts", "export function keepItem() {}\n");
    // a package the file's `package.json` names, its types, a scoped one,
    // and Node's own modules with the prefix and without
    write(
        &ws,
        "web/b/user.ts",
        "import { chunk } from 'lodash/fp';\nimport { leftPad } from 'left-pad';\nimport { kitTool } from '@scope/kit/tools';\nimport { join } from 'node:path';\nimport { readFileSync } from 'fs';\n\nchunk();\nleftPad();\nkitTool();\njoin();\nreadFileSync();\n",
    );
    assert!(uses(&ws, "web/b/user.ts").is_empty());
    // an alias no config that was read leads anywhere: the name is left to
    // link by its spelling, and says so
    write(
        &ws,
        "web/b/alias.ts",
        "import { keepItem } from '~/a/keep';\n\nkeepItem();\n",
    );
    assert_eq!(
        uses(&ws, "web/b/alias.ts"),
        [link("web/a/keep.ts", &["keepItem"], 0)]
    );
    // a package of the project's own, by the name its `package.json` gives it
    write(
        &ws,
        "packages/ui/package.json",
        "{ \"name\": \"@shop/ui\", \"main\": \"src/index.ts\" }\n",
    );
    write(
        &ws,
        "packages/ui/src/index.ts",
        "export function Button() {}\n",
    );
    write(
        &ws,
        "packages/app/package.json",
        "{ \"name\": \"@shop/app\", \"dependencies\": { \"@shop/ui\": \"workspace:*\" } }\n",
    );
    write(
        &ws,
        "packages/app/src/main.ts",
        "import { Button } from '@shop/ui';\n\nButton();\n",
    );
    assert_eq!(
        uses(&ws, "packages/app/src/main.ts"),
        [link("packages/ui/src/index.ts", &["Button"], 1)]
    );
}

#[test]
fn a_package_of_many_files_links_each_to_the_mates_it_names_and_to_no_other() {
    let (_guard, ws) = places();
    write(&ws, "go/go.mod", "module example.com/big\n");
    for n in 0..700 {
        write(
            &ws,
            &format!("go/big/f{n:03}.go"),
            &format!(
                "package big\n\nfunc Func{n}() int {{\n\treturn Func{}() + helper{}()\n}}\n\nfunc helper{n}() int {{ return {n} }}\n",
                (n + 650) % 700,
                (n + 1) % 700
            ),
        );
    }
    // asked of the program in a run of its own: this many files read here
    // would keep the other tests of this file waiting for their maps
    let facts_of = |file: &str| -> Value {
        let out = program()
            .arg("--workspace")
            .arg(&ws)
            .args(["topo", "--file", file, "--facts"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    // a mate past the six hundredth is in reach as the first is
    let first = facts_of("go/big/f000.go");
    assert_eq!(
        first["uses"],
        json!([
            {"path": "go/big/f001.go", "names": ["helper1"], "kind": 1},
            {"path": "go/big/f650.go", "names": ["Func650"], "kind": 1}
        ])
    );
    let far = facts_of("go/big/f650.go");
    assert_eq!(
        (&far["files"], &far["used_by_count"]),
        (&json!(700), &json!(2))
    );
    // Java: the files of a package see each other with no import
    let (_guard, ws) = places();
    for n in 0..40 {
        write(
            &ws,
            &format!("java/src/shop/Type{n}.java"),
            &format!(
                "package shop;\n\npublic class Type{n} {{\n    Type{} next;\n}}\n",
                (n + 1) % 40
            ),
        );
    }
    assert_eq!(
        uses(&ws, "java/src/shop/Type0.java"),
        [link("java/src/shop/Type1.java", &["Type1"], 1)]
    );
}

#[test]
fn what_changes_with_a_file_says_whether_it_is_a_file_of_the_map() {
    let (_guard, ws) = places();
    git(&ws, &["init", "-q"]);
    write(&ws, "src/a.rs", "pub fn a() {}\n");
    write(&ws, "src/b.rs", "pub fn b() {}\n");
    write(&ws, "src/c.rs", "pub fn c() {}\n");
    write(&ws, "notes.md", "start\n");
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "start"]);
    for round in 0..3 {
        write(&ws, "src/a.rs", &format!("pub fn a() {{}}\n// {round}\n"));
        write(&ws, "src/b.rs", &format!("pub fn b() {{}}\n// {round}\n"));
        write(&ws, "notes.md", &format!("{round}\n"));
        git(&ws, &["commit", "-qam", "together"]);
        write(&ws, "src/c.rs", &format!("pub fn c() {{}}\n// {round}\n"));
        git(&ws, &["commit", "-qam", "c alone"]);
    }
    let with = |ctx: &ToolCtx| -> Vec<(String, bool)> {
        ibexx::topo::file_facts(ctx, "src/a.rs")
            .unwrap()
            .changes_with
            .into_iter()
            .map(|together| (together.path, together.mapped))
            .collect()
    };
    // a file in no language the map reads is named, and marked
    assert_eq!(
        with(&ctx(&ws)),
        [
            ("notes.md".to_string(), false),
            ("src/b.rs".to_string(), true)
        ]
    );
    // and so is one the map's limit cut
    let mut limited = ctx(&ws);
    limited.map_files = Some(1);
    let map = Map::build(&limited).unwrap();
    assert_eq!(map.ranked(), ["src/a.rs"]);
    assert_eq!(
        with(&limited),
        [
            ("notes.md".to_string(), false),
            ("src/b.rs".to_string(), false)
        ]
    );
    assert_eq!(
        serde_json::to_value(
            &ibexx::topo::file_facts(&limited, "src/a.rs")
                .unwrap()
                .changes_with[1]
        )
        .unwrap(),
        json!({"path": "src/b.rs", "times": 4, "mapped": false})
    );
}

#[test]
fn a_file_the_person_keeps_out_or_the_limit_cut_is_in_no_facts_trace_or_reach() {
    let (_guard, ws) = chained_project();
    let all = ctx(&ws);
    assert_eq!(
        ibexx::topo::trace(&all, "src/b.rs", "src/core.rs")
            .unwrap()
            .hops,
        ["src/b.rs", "src/mid.rs", "src/core.rs"]
    );
    // the person's ignore file: `mid` is gone, and with it the way through it
    write(&ws, ".ibexxignore", "src/mid.rs\n");
    let kept_out = ctx(&ws);
    let core = ibexx::topo::file_facts(&kept_out, "src/core.rs").unwrap();
    let users: Vec<&str> = core.used_by.iter().map(|link| link.path.as_str()).collect();
    assert_eq!((core.files, users, core.reach), (4, vec!["src/a.rs"], 1));
    assert!(ibexx::topo::file_facts(&kept_out, "src/mid.rs").is_err());
    assert!(ibexx::topo::trace(&kept_out, "src/b.rs", "src/mid.rs").is_err());
    assert_eq!(
        ibexx::topo::trace(&kept_out, "src/b.rs", "src/core.rs")
            .unwrap()
            .hops,
        Vec::<String>::new()
    );
    let reach = ibexx::topo::reached(&kept_out, "src/core.rs").unwrap();
    assert_eq!(
        (reach.rings, reach.all),
        (vec![vec!["src/a.rs".to_string()]], 1)
    );
    assert!(ibexx::topo::reached(&kept_out, "src/mid.rs").is_err());
    fs::remove_file(ws.join(".ibexxignore")).unwrap();

    // the limit: the two best ranked stay, and nothing is said of the rest
    let mut limited = ctx(&ws);
    limited.map_files = Some(2);
    let map = Map::build(&limited).unwrap();
    let mut kept = map.ranked();
    kept.sort();
    assert_eq!(kept, ["src/core.rs", "src/mid.rs"]);
    let core = ibexx::topo::file_facts(&limited, "src/core.rs").unwrap();
    let users: Vec<&str> = core.used_by.iter().map(|link| link.path.as_str()).collect();
    assert_eq!((core.files, users, core.reach), (2, vec!["src/mid.rs"], 1));
    assert!(ibexx::topo::file_facts(&limited, "src/a.rs").is_err());
    assert!(ibexx::topo::trace(&limited, "src/a.rs", "src/core.rs").is_err());
    assert_eq!(
        ibexx::topo::trace(&limited, "src/mid.rs", "src/core.rs")
            .unwrap()
            .hops,
        ["src/mid.rs", "src/core.rs"]
    );
    let reach = ibexx::topo::reached(&limited, "src/core.rs").unwrap();
    assert_eq!(
        (reach.rings, reach.all),
        (vec![vec!["src/mid.rs".to_string()]], 1)
    );
    assert!(ibexx::topo::reached(&limited, "src/b.rs").is_err());
}
