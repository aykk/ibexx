//! A shell command that names a path outside the project folder is told
//! from one that stays in it, by its words alone.

use ibexx::effects::{Decision, Effect, Policy};
use ibexx::outside::{of_call, of_command};
use serde_json::json;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn folders() -> (&'static Path, &'static Path) {
    if cfg!(windows) {
        (
            Path::new(r"C:\Users\ada\dev\app"),
            Path::new(r"C:\Users\ada"),
        )
    } else {
        (Path::new("/home/ada/dev/app"), Path::new("/home/ada"))
    }
}

fn leaves(command: &str) -> Option<String> {
    let (workspace, home) = folders();
    of_command(workspace, Some(home), command)
}

#[test]
fn a_command_in_the_project_is_not_one_that_leaves_it() {
    for inside in [
        "cargo test --locked",
        "ls -la src",
        "cat src/main.rs | head -20",
        "npm run dev -- --port 3000",
        // nothing of the person's is in /dev/null
        "curl -s -o /dev/null -w \"%{http_code}\\n\" http://localhost:3000/ 2>/dev/null",
        // down into a folder and back up to where it began
        "cd app/src-tauri && cargo test && cd ../..",
        "cd web && cat ../README.md",
        // a pattern, not a path
        "grep -rn '/foo/bar' src",
        "sed -i 's/a/b/' src/x.rs",
        // the project by its own whole name
        "ls ~/dev/app/src",
        "FOO=1 cargo build",
    ] {
        assert_eq!(leaves(inside), None, "{inside}");
    }
}

#[test]
fn a_command_that_names_a_path_outside_the_project_is_found() {
    // what a model ran when it was asked which program it was in
    for (outside, named) in [
        (
            "cat ~/.claude/settings.json 2>/dev/null | head -60",
            "~/.claude/settings.json",
        ),
        ("ls ~ 2>/dev/null | head -20", "~"),
        ("cd /; ls", "/"),
        ("ls -la ../other-project", "../other-project"),
        ("cd .. && ls", ".."),
        ("cd src && cat ../../notes.txt", "../../notes.txt"),
        ("cat $HOME/.ssh/id_rsa", "$HOME/.ssh/id_rsa"),
        ("ls ~/dev", "~/dev"),
        (
            "python tool.py --config=~/.config/tool.json",
            "~/.config/tool.json",
        ),
        ("echo hi > ~/out.txt", "~/out.txt"),
    ] {
        assert_eq!(leaves(outside).as_deref(), Some(named), "{outside}");
    }
    let whole = if cfg!(windows) {
        r"type C:\Users\ada\.claude.json"
    } else {
        "cat /home/ada/.claude.json"
    };
    assert!(leaves(whole).is_some(), "{whole}");
}

#[test]
fn only_the_shell_is_looked_at_and_an_unknown_home_is_outside() {
    let (workspace, _) = folders();
    // a file tool is kept to the folder by itself
    assert_eq!(
        of_call(workspace, "read_file", &json!({"path": "~/x"})),
        None
    );
    assert!(of_call(workspace, "shell", &json!({"command": "ls ~/.claude"})).is_some());
    assert_eq!(
        of_call(workspace, "shell", &json!({"command": "ls src"})),
        None
    );
    // where the home folder is not known it cannot be shown to be inside
    assert_eq!(
        of_command(workspace, None, "ls ~/dev/app").as_deref(),
        Some("~/dev/app")
    );
}

#[test]
fn a_call_that_leaves_the_folder_is_asked_about_though_its_effect_runs_unasked() {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let all = [
        Effect::Read,
        Effect::Write,
        Effect::Network,
        Effect::Irreversible,
    ];
    let policy = Policy::allowing(all).with_approver(Arc::new(move |_, _, _| {
        count.fetch_add(1, Ordering::SeqCst);
        false
    }));
    let call = json!({"command": "cat ~/.claude/settings.json"});
    // any other call of the shell runs with nobody asked
    assert_eq!(
        policy.decide("shell", &call, Effect::Irreversible),
        Decision::AutoAllowed
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    // this one is asked about, and the answer was no
    assert_eq!(
        policy.decide_outside("shell", &call, Effect::Irreversible),
        Decision::Denied
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // nobody to ask: a run that was allowed everything goes on as it did
    let alone = Policy::allowing(all);
    assert_eq!(
        alone.decide_outside("shell", &call, Effect::Irreversible),
        Decision::AutoAllowed
    );
}
