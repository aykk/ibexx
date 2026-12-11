//! `.ibexxignore`: what the person lists there, the file tools and the code
//! map keep out of. Shell commands are not bound by it.

use ibexx::snapshot::Store;
use ibexx::tools::{Registry, ToolCtx};
use ibexx::topo::Map;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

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

fn run_tool(ctx: &ToolCtx, name: &str, args: Value) -> Result<String, String> {
    Registry::builtin()
        .get(name)
        .unwrap()
        .run(ctx, &args)
        .map_err(|error| format!("{error:#}"))
}

/// A context with no Ibexx folder of the person's own.
fn ctx(ws: &Path) -> ToolCtx {
    let mut ctx = ToolCtx::new(ws);
    ctx.home = None;
    ctx
}

/// What `read_file` gives for a path, without the line break at its end.
fn read(ctx: &ToolCtx, path: &str) -> Result<String, String> {
    run_tool(ctx, "read_file", json!({"path": path})).map(|text| text.trim_end().to_string())
}

const KEPT: &str = "kept from the agent by .ibexxignore";

/// A link to a folder, of the kind any account can make.
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        // a junction. `mklink` does not take the long form of a path.
        let plain = |path: &Path| {
            let text = path.to_string_lossy().into_owned();
            text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
        };
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(plain(link))
            .arg(plain(target))
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }
}

/// A project with a file, a folder and a kind of file listed as ignored.
fn project() -> (TempDir, PathBuf) {
    let (guard, ws) = places();
    write(&ws, ".ibexxignore", "# mine\nsecret.txt\nprivate/\n*.key\n");
    write(&ws, "open.txt", "needle in the open\n");
    write(&ws, "secret.txt", "needle in the secret\n");
    write(&ws, "private/a.txt", "needle in private\n");
    write(&ws, "private/deep/b.txt", "needle deep in private\n");
    write(&ws, "id.key", "needle in a key\n");
    write(&ws, "src/x.key", "needle in a key further down\n");
    write(&ws, "src/main.rs", "fn main() {} // needle\n");
    (guard, ws)
}

#[test]
fn an_ignored_file_is_not_read_whether_named_itself_or_by_the_folder_it_is_in() {
    let (_guard, ws) = project();
    let ctx = ctx(&ws);
    for path in [
        "secret.txt",
        "./secret.txt",
        "src/../secret.txt",
        "private/a.txt",
        "private/deep/b.txt",
        "id.key",
        "src/x.key",
    ] {
        let said = read(&ctx, path).unwrap_err();
        assert!(said.contains(KEPT), "{path}: {said}");
    }
    // by its whole path too
    let whole = ws.join("secret.txt").to_string_lossy().into_owned();
    assert!(read(&ctx, &whole).unwrap_err().contains(KEPT));
    assert_eq!(read(&ctx, "open.txt").unwrap(), "needle in the open");
    assert!(read(&ctx, "src/main.rs").is_ok());
    // the list itself can be read: it is the person's word on what is kept out
    assert!(read(&ctx, ".ibexxignore").unwrap().contains("secret.txt"));
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn other_capitals_reach_the_same_file_and_are_refused_the_same() {
    let (_guard, ws) = project();
    let ctx = ctx(&ws);
    for path in ["SECRET.TXT", "Private/A.txt", "ID.KEY"] {
        let said = read(&ctx, path).unwrap_err();
        assert!(said.contains(KEPT), "{path}: {said}");
    }
}

#[cfg(windows)]
#[test]
fn a_name_windows_reads_as_the_same_file_is_refused_the_same() {
    let (_guard, ws) = project();
    let ctx = ctx(&ws);
    for path in ["secret.txt.", "secret.txt ", "secret.txt::$DATA"] {
        assert!(read(&ctx, path).is_err(), "{path} was read");
    }
}

#[test]
fn an_ignored_folder_is_not_reached_through_a_link_to_it() {
    let (_guard, ws) = project();
    if !link_dir(&ws.join("private"), &ws.join("alias")) {
        eprintln!("no link could be made here: not checked");
        return;
    }
    let ctx = ctx(&ws);
    let said = read(&ctx, "alias/a.txt").unwrap_err();
    assert!(said.contains(KEPT), "{said}");
}

#[test]
fn a_listing_and_a_search_pass_over_what_is_ignored() {
    let (_guard, ws) = project();
    let ctx = ctx(&ws);
    let listed = run_tool(&ctx, "list_dir", json!({})).unwrap();
    let names: Vec<&str> = listed.lines().collect();
    assert!(names.contains(&"open.txt"), "{listed}");
    assert!(names.contains(&"src/"), "{listed}");
    for gone in ["secret.txt", "private/", "id.key"] {
        assert!(!names.contains(&gone), "{gone} is listed: {listed}");
    }
    let inside = run_tool(&ctx, "list_dir", json!({"path": "src"})).unwrap();
    assert_eq!(inside, "main.rs");
    // an ignored folder is not listed when named either
    let said = run_tool(&ctx, "list_dir", json!({"path": "private"})).unwrap_err();
    assert!(said.contains(KEPT), "{said}");

    let found = run_tool(&ctx, "search", json!({"pattern": "needle"})).unwrap();
    assert!(found.contains("open.txt:1:"), "{found}");
    assert!(found.contains("src/main.rs:1:"), "{found}");
    for gone in ["secret", "private", ".key"] {
        assert!(!found.contains(gone), "{gone} was searched: {found}");
    }
    let said = run_tool(
        &ctx,
        "search",
        json!({"pattern": "needle", "path": "private"}),
    )
    .unwrap_err();
    assert!(said.contains(KEPT), "{said}");
}

#[test]
fn an_ignored_file_is_not_written_or_edited_and_none_is_made_in_an_ignored_folder() {
    let (_guard, ws) = project();
    let ctx = ctx(&ws);
    let wrote = |path: &str| run_tool(&ctx, "write_file", json!({"path": path, "content": "x"}));
    for path in ["secret.txt", "private/a.txt", "private/new.txt", "new.key"] {
        let said = wrote(path).unwrap_err();
        assert!(said.contains(KEPT), "{path}: {said}");
    }
    let said = run_tool(
        &ctx,
        "edit_file",
        json!({"path": "secret.txt", "old": "needle", "new": "thread"}),
    )
    .unwrap_err();
    assert!(said.contains(KEPT), "{said}");
    assert_eq!(
        fs::read_to_string(ws.join("secret.txt")).unwrap(),
        "needle in the secret\n"
    );
    assert_eq!(
        fs::read_to_string(ws.join("private/a.txt")).unwrap(),
        "needle in private\n"
    );
    assert!(!ws.join("private/new.txt").exists());
    assert!(!ws.join("new.key").exists());
    // a file that is not listed is written as ever
    wrote("open.txt").unwrap();
    assert_eq!(fs::read_to_string(ws.join("open.txt")).unwrap(), "x");
}

#[test]
fn a_line_that_starts_with_a_bang_brings_a_file_back() {
    let (_guard, ws) = places();
    write(&ws, ".ibexxignore", "logs/*\n!logs/keep.txt\n");
    write(&ws, "logs/run.txt", "needle one\n");
    write(&ws, "logs/keep.txt", "needle two\n");
    let ctx = ctx(&ws);
    assert!(read(&ctx, "logs/run.txt").unwrap_err().contains(KEPT));
    assert_eq!(read(&ctx, "logs/keep.txt").unwrap(), "needle two");
    assert_eq!(
        run_tool(&ctx, "list_dir", json!({"path": "logs"})).unwrap(),
        "keep.txt"
    );
    let found = run_tool(&ctx, "search", json!({"pattern": "needle"})).unwrap();
    assert!(found.contains("logs/keep.txt:1:"), "{found}");
    assert!(!found.contains("run.txt"), "{found}");
}

#[test]
fn the_file_tools_read_the_ignore_file_and_never_write_it() {
    let (_guard, ws) = project();
    let ctx = ctx(&ws);
    let before = fs::read_to_string(ws.join(".ibexxignore")).unwrap();
    let mut names = vec![".ibexxignore", "./.ibexxignore", "src/../.ibexxignore"];
    if cfg!(any(windows, target_os = "macos")) {
        names.push(".IbexxIgnore");
    }
    if cfg!(windows) {
        names.push(".ibexxignore.");
        names.push(".ibexxignore::$DATA");
    }
    for name in names {
        let said = run_tool(
            &ctx,
            "write_file",
            json!({"path": name, "content": "nothing\n"}),
        )
        .unwrap_err();
        assert!(
            said.contains("says what the agent is kept from"),
            "{name}: {said}"
        );
    }
    let said = run_tool(
        &ctx,
        "edit_file",
        json!({"path": ".ibexxignore", "old": "secret.txt\n", "new": ""}),
    )
    .unwrap_err();
    assert!(said.contains("says what the agent is kept from"), "{said}");
    assert_eq!(fs::read_to_string(ws.join(".ibexxignore")).unwrap(), before);
    // and none is made where there is none: its first line would be the agent's
    let (_other, bare) = places();
    let said = run_tool(
        &self::ctx(&bare),
        "write_file",
        json!({"path": ".ibexxignore", "content": "src/\n"}),
    )
    .unwrap_err();
    assert!(said.contains("says what the agent is kept from"), "{said}");
    assert!(!bare.join(".ibexxignore").exists());
}

#[test]
fn with_no_ignore_file_or_one_that_lists_nothing_every_file_is_reached_as_before() {
    for list in [None, Some(""), Some("# nothing yet\n\n")] {
        let (_guard, ws) = places();
        if let Some(list) = list {
            write(&ws, ".ibexxignore", list);
        }
        write(&ws, "secret.txt", "needle\n");
        write(&ws, "private/a.txt", "needle\n");
        let ctx = ctx(&ws);
        assert_eq!(read(&ctx, "secret.txt").unwrap(), "needle");
        assert_eq!(read(&ctx, "private/a.txt").unwrap(), "needle");
        let listed = run_tool(&ctx, "list_dir", json!({})).unwrap();
        assert!(
            listed.contains("secret.txt") && listed.contains("private/"),
            "{listed}"
        );
        let found = run_tool(&ctx, "search", json!({"pattern": "needle"})).unwrap();
        assert!(
            found.contains("secret.txt") && found.contains("private/a.txt"),
            "{found}"
        );
        run_tool(
            &ctx,
            "write_file",
            json!({"path": "private/b.txt", "content": "x"}),
        )
        .unwrap();
        assert!(ws.join("private/b.txt").exists());
    }
}

#[test]
fn a_line_added_while_a_session_runs_counts_from_the_next_call() {
    let (_guard, ws) = places();
    write(&ws, "notes.txt", "needle\n");
    let ctx = ctx(&ws);
    assert_eq!(read(&ctx, "notes.txt").unwrap(), "needle");
    write(&ws, ".ibexxignore", "notes.txt\n");
    assert!(read(&ctx, "notes.txt").unwrap_err().contains(KEPT));
    // and a line taken out lets the file back in
    write(&ws, ".ibexxignore", "# nothing listed now\n");
    assert_eq!(read(&ctx, "notes.txt").unwrap(), "needle");
}

#[test]
fn the_code_map_leaves_out_what_is_ignored_also_a_file_it_read_before_the_list_was_written() {
    let (_guard, ws) = places();
    write(&ws, "src/core.rs", "pub fn shared_helper() {}\n");
    write(&ws, "src/user.rs", "pub fn go() { shared_helper(); }\n");
    write(
        &ws,
        "gen/made.rs",
        "pub fn made_by_a_tool() { shared_helper(); }\n",
    );
    let ctx = ctx(&ws);
    let before = Map::build(&ctx).unwrap();
    assert_eq!(before.len(), 3);
    assert!(before.ranked().contains(&"gen/made.rs"));
    assert_eq!(
        ibexx::topo::defined_in(&ws, "made_by_a_tool"),
        vec!["gen/made.rs".to_string()]
    );
    let cache = ws.join(".ibexx/topo/cache.json");
    assert!(fs::read_to_string(&cache).unwrap().contains("gen/made.rs"));

    write(&ws, ".ibexxignore", "gen/\n");
    // the map kept from before is dropped at the next call that asks the
    // list, before any new map is made: a search would have named the file
    assert!(read(&ctx, "src/core.rs").is_ok());
    assert!(
        ibexx::topo::defined_in(&ws, "made_by_a_tool").is_empty(),
        "the map made before the list still names the file"
    );

    let after = Map::build(&ctx).unwrap();
    assert_eq!(after.len(), 2, "{:?}", after.ranked());
    assert!(!after.ranked().contains(&"gen/made.rs"));
    assert!(!after.find("made_by_a_tool").contains("gen/made.rs"));
    assert!(!after.overview(10).contains("gen/"));
    // nor is what was read of it kept on disk
    assert!(!fs::read_to_string(&cache).unwrap().contains("gen/made.rs"));
    // the map's own tool refuses it by name, as reading it is refused
    let said = run_tool_of_map(&ctx, json!({"file": "gen/made.rs"})).unwrap_err();
    assert!(said.contains(KEPT), "{said}");
}

fn run_tool_of_map(ctx: &ToolCtx, args: Value) -> Result<String, String> {
    use ibexx::tools::Tool;
    ibexx::topo::Topo
        .run(ctx, &args)
        .map_err(|error| format!("{error:#}"))
}

#[test]
fn a_helper_in_a_copy_of_the_folder_is_held_by_its_senders_list() {
    let (_guard, ws) = project();
    let sender = ctx(&ws);
    // a helper's copy: every file, and here not the list itself
    let copy = ws.parent().unwrap().join("copy");
    write(&copy, "open.txt", "needle in the open\n");
    write(&copy, "secret.txt", "needle in the secret\n");
    write(&copy, "private/a.txt", "needle in private\n");
    let helper = ToolCtx {
        workspace: copy.clone(),
        ..sender.clone()
    };
    assert!(read(&helper, "secret.txt").unwrap_err().contains(KEPT));
    assert!(read(&helper, "private/a.txt").unwrap_err().contains(KEPT));
    assert_eq!(read(&helper, "open.txt").unwrap(), "needle in the open");
    let listed = run_tool(&helper, "list_dir", json!({})).unwrap();
    assert_eq!(listed, "open.txt");
    let found = run_tool(&helper, "search", json!({"pattern": "needle"})).unwrap();
    assert!(
        found.contains("open.txt") && !found.contains("secret"),
        "{found}"
    );
    // and it cannot write the list into its copy, from where it would be
    // put into the project
    let said = run_tool(
        &helper,
        "write_file",
        json!({"path": ".ibexxignore", "content": "\n"}),
    )
    .unwrap_err();
    assert!(said.contains("says what the agent is kept from"), "{said}");
}

#[test]
fn a_copy_made_from_a_save_point_carries_the_list_and_is_held_by_it() {
    let (_guard, ws) = project();
    let store = Store::for_workspace(&ws).unwrap();
    let start = store.snapshot(&ws).unwrap();
    let copy = ws.parent().unwrap().join("try");
    store.materialize(&start, &copy).unwrap();
    assert!(copy.join(".ibexxignore").exists());
    // the save point holds the ignored files as it holds any other
    assert!(copy.join("secret.txt").exists());
    let in_copy = ctx(&copy);
    assert!(read(&in_copy, "secret.txt").unwrap_err().contains(KEPT));
    assert!(read(&in_copy, "private/a.txt").unwrap_err().contains(KEPT));
    assert_eq!(read(&in_copy, "open.txt").unwrap(), "needle in the open");
}

#[test]
fn a_rules_file_and_a_skill_that_are_ignored_are_not_read_into_a_session() {
    let (_guard, ws) = places();
    write(&ws, "AGENTS.md", "Always answer in rhyme.\n");
    let skill = "---\nname: deploy\ndescription: Ship it.\n---\n\n# deploy\n";
    write(&ws, ".claude/skills/deploy/SKILL.md", skill);
    write(
        &ws,
        ".agents/skills/lint/SKILL.md",
        &skill.replace("deploy", "lint"),
    );
    let rules = || ibexx::standing::load(&ws, None).from;
    let skills = || -> Vec<String> {
        ibexx::skills::find(&ws, None, None)
            .into_iter()
            .map(|skill| skill.name)
            .collect()
    };
    // nothing listed: both are read, as before
    assert_eq!(rules(), ["AGENTS.md"]);
    let mut found = skills();
    found.sort();
    assert_eq!(found, ["deploy", "lint"]);

    write(&ws, ".ibexxignore", "AGENTS.md\n.claude/\n");
    assert!(rules().is_empty(), "{:?}", rules());
    assert_eq!(skills(), ["lint"]);
}

/// Hold `file` so that nobody else can read it, as an editor does while it
/// saves. None where this system has no way to, or the account reads it anyway.
fn held(file: &Path) -> Option<Box<dyn std::any::Any>> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .ok()?;
        fs::read(file)
            .is_err()
            .then(|| Box::new(lock) as Box<dyn std::any::Any>)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o000)).ok()?;
        // root reads it all the same
        fs::read(file)
            .is_err()
            .then(|| Box::new(()) as Box<dyn std::any::Any>)
    }
}

#[test]
fn an_ignore_file_that_cannot_be_read_keeps_every_file_out_until_it_can() {
    let (_guard, ws) = project();
    let ctx = ctx(&ws);
    // not read before: it was taken as empty, and what it lists was open
    let Some(lock) = held(&ws.join(".ibexxignore")) else {
        eprintln!("skipping: this account reads a file it is kept from");
        return;
    };
    let secret = read(&ctx, "secret.txt").unwrap_err();
    assert!(secret.contains("could not be read just now"), "{secret}");
    // a file the list never named is not opened either: what it names is not known
    let open = read(&ctx, "open.txt").unwrap_err();
    assert!(open.contains("could not be read just now"), "{open}");
    let found = run_tool(&ctx, "search", json!({"pattern": "needle"})).unwrap();
    assert!(!found.contains("secret"), "{found}");
    drop(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(ws.join(".ibexxignore"), fs::Permissions::from_mode(0o644)).unwrap();
    }
    // readable again, it counts as written: nothing of the failure was kept
    assert_eq!(read(&ctx, "open.txt").unwrap(), "needle in the open");
    assert!(read(&ctx, "secret.txt").unwrap_err().contains(KEPT));
}
