//! What the person allowed for good in a project: what is remembered for a
//! call, what a remembered rule covers, where it is kept, and how the gate
//! and the command line use it.

use ibexx::allowed::{has_operators, Allowed, Rule};
use ibexx::effects::{Decision, Effect, Policy};
use serde_json::json;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn places() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    (dir, ws, home)
}

fn shell(command: &str) -> serde_json::Value {
    json!({ "command": command })
}

fn starts(text: &str) -> Rule {
    Rule::Starts(text.to_string())
}

fn exactly(text: &str) -> Rule {
    Rule::Exactly(text.to_string())
}

// ------------------------------------------------- what would be remembered

#[test]
fn a_command_is_remembered_by_how_it_starts_and_a_risky_one_only_as_it_stands() {
    let rule = |command: &str| Rule::for_call("shell", &shell(command)).unwrap();
    // a program and its subcommand, whatever follows
    assert_eq!(rule("cargo test"), starts("cargo test"));
    assert_eq!(rule("cargo test --lib -- parses"), starts("cargo test"));
    assert_eq!(rule("python score.py dev"), starts("python score.py"));
    assert_eq!(rule("pytest"), starts("pytest"));
    // a flag or a path right after the program decides what the line does
    assert_eq!(rule("ls -la"), exactly("ls -la"));
    assert_eq!(rule("python -c pass"), exactly("python -c pass"));
    assert_eq!(
        rule("node ./scripts/build.js"),
        exactly("node ./scripts/build.js")
    );
    // programs whose arguments decide what is destroyed, sent or run
    assert_eq!(rule("rm -rf build"), exactly("rm -rf build"));
    assert_eq!(rule("rm build"), exactly("rm build"));
    assert_eq!(
        rule("curl https://example.com"),
        exactly("curl https://example.com")
    );
    assert_eq!(
        rule("C:/tools/Curl.EXE https://example.com"),
        exactly("C:/tools/Curl.EXE https://example.com")
    );
    assert_eq!(rule("bash deploy.sh"), exactly("bash deploy.sh"));
    // a line that chains commands is only ever that line
    assert_eq!(
        rule("cargo test && rm -rf target"),
        exactly("cargo test && rm -rf target")
    );
    // any other tool is remembered by its name
    assert_eq!(
        Rule::for_call("web_search", &json!({"query": "x"})),
        Some(Rule::Tool("web_search".to_string()))
    );
    // and the person is told in words what they are saying yes to
    assert_eq!(
        rule("cargo test").label(),
        "commands that start with `cargo test`"
    );
    assert_eq!(rule("rm -rf build").label(), "exactly `rm -rf build`");
}

// ------------------------------------------------------ what a rule covers

#[test]
fn a_rule_for_how_a_command_starts_never_covers_a_line_that_carries_a_second_command() {
    let rule = starts("cargo test");
    let covers = |command: &str| rule.covers("shell", &shell(command));
    assert!(covers("cargo test"));
    assert!(covers("cargo test --lib -- parses"));
    assert!(covers("  cargo test  "));
    // another program that begins with the same letters
    assert!(!covers("cargo testing"));
    assert!(!covers("cargo"));
    // every way of making a second command ride along, or of sending output somewhere
    for line in [
        "cargo test; rm -rf /",
        "cargo test && rm -rf /",
        "cargo test || rm -rf /",
        "cargo test | tee out.txt",
        "cargo test > out.txt",
        "cargo test < in.txt",
        "cargo test & rm -rf /",
        "cargo test $(rm -rf /)",
        "cargo test `rm -rf /`",
        "cargo test ${HOME}",
        "cargo test\nrm -rf /",
        "cargo test -- \"a; b\"",
        "(cargo test)",
    ] {
        assert!(has_operators(line), "{line:?} should count as chained");
        assert!(!covers(line), "{line:?} must not be covered");
    }
    // it is a rule about the shell, not about other tools
    assert!(!rule.covers("write_file", &shell("cargo test")));
}

#[test]
fn an_exact_rule_covers_that_line_only_and_a_tool_rule_that_tool_only() {
    let rule = exactly("rm -rf build");
    assert!(rule.covers("shell", &shell("rm -rf build")));
    assert!(!rule.covers("shell", &shell("rm -rf build /")));
    assert!(!rule.covers("shell", &shell("rm -rf builds")));
    // a chained line that was allowed as it stands stays allowed as it stands
    let chained = exactly("cargo fmt && cargo test");
    assert!(chained.covers("shell", &shell("cargo fmt && cargo test")));
    assert!(!chained.covers("shell", &shell("cargo fmt && cargo test && rm -rf /")));

    let tool = Rule::Tool("web_search".to_string());
    assert!(tool.covers("web_search", &json!({"query": "anything"})));
    assert!(!tool.covers("web_fetch", &json!({"url": "https://example.com"})));
    // a rule that names the shell as a tool would allow every command: it covers nothing
    assert!(!Rule::Tool("shell".to_string()).covers("shell", &shell("rm -rf /")));
}

#[test]
fn a_program_that_runs_other_programs_is_never_remembered_by_how_it_starts() {
    let rule = |command: &str| Rule::for_call("shell", &shell(command)).unwrap();
    // the rule would read "commands that start with `timeout 60`", and that
    // is every command there is
    for line in [
        "timeout 60 cargo test",
        "env",
        "env rm build",
        "time rm build",
        "find src -name x",
        "docker run hello",
        "command rm x",
        "busybox rm x",
        // an assignment in front, or quotes around the name: `rm` all the same
        "X=1 rm build",
        "CI=1 rm -rf build",
        "\"rm\" build",
        // git writes files and runs programs on the word of its flags
        "git log --oneline -5",
    ] {
        assert_eq!(rule(line), exactly(line), "{line}");
    }
    // a subcommand that runs what follows it: the rule takes in what it runs
    assert_eq!(rule("uv run pytest -q"), starts("uv run pytest"));
    assert_eq!(rule("npm exec tsc"), starts("npm exec tsc"));
    assert_eq!(rule("uv run rm x"), exactly("uv run rm x"));
    assert_eq!(rule("npm run build"), starts("npm run build"));
}

#[test]
fn a_remembered_start_covers_plain_arguments_inside_the_project_and_nothing_else() {
    let rule = starts("cargo test");
    let covers = |command: &str| rule.covers("shell", &shell(command));
    for line in [
        "cargo test --lib -- parses",
        "cargo test --test undo a_name",
        "cargo test --manifest-path=sub/Cargo.toml",
        "cargo test --manifest-path sub/Cargo.toml",
    ] {
        assert!(covers(line), "{line:?} should be covered");
    }
    for line in [
        // somewhere outside the project
        "cargo test --manifest-path /tmp/x/Cargo.toml",
        "cargo test --manifest-path=/tmp/x/Cargo.toml",
        "cargo test --manifest-path=../x/Cargo.toml",
        "cargo test --manifest-path C:/x/Cargo.toml",
        "cargo test -o/tmp/x",
        // what the shell would turn into something else
        "cargo test $HOME",
        "cargo test ~/x",
        "cargo test src/*.rs",
        "cargo test src/?.rs",
        "cargo test 'a b'",
        "cargo test a\\ b",
        "cargo test {a,b}",
        "cargo test #x",
        // the harness's own folder and git's
        "cargo test --target-dir=.ibexx/x",
        "cargo test --target-dir .git/hooks",
        "cargo test --target-dir .GIT/hooks",
        // a space that is not a space to the shell
        "cargo test\u{a0}x",
        "cargo test a\u{2028}b",
        // a program that destroys, among the arguments
        "cargo test rm",
    ] {
        assert!(!covers(line), "{line:?} must not be covered");
    }
    // a rule an earlier version kept for a runner or for git covers nothing now
    assert!(!starts("timeout 60").covers("shell", &shell("timeout 60 rm -rf victim")));
    assert!(!starts("timeout 60").covers("shell", &shell("timeout 60 cargo test")));
    assert!(!starts("find src").covers(
        "shell",
        &shell("find src -maxdepth 0 -exec rm -rf victim2 {} +")
    ));
    assert!(!starts("git log").covers("shell", &shell("git log --output=out.txt")));
    assert!(!starts("X=1 rm").covers("shell", &shell("X=1 rm build")));
}

#[test]
fn a_remembered_start_does_not_cover_arguments_that_swap_in_another_program() {
    let covers = |start: &str, command: &str| starts(start).covers("shell", &shell(command));
    // what a person means by "always": the program, with its ordinary arguments
    for (start, line) in [
        ("npm test", "npm test -- --watch"),
        ("npm test", "npm test src/a.test.js"),
        ("npm run build", "npm run build -- --verbose"),
        ("make test", "make test -j4"),
        ("cargo test", "cargo test -p ibexx --lib"),
        ("cargo test", "cargo test --profile release"),
        ("go test", "go test -run TestA ./..."),
    ] {
        assert!(covers(start, line), "{line:?} should be covered");
    }
    // another shell, runner, file of code or settings, handed over on the line
    for (start, line) in [
        ("npm run build", "npm run build --script-shell=./x.sh"),
        ("npm run build", "npm run build --script-shell ./x.sh"),
        ("npm test", "npm test --node-options=--require=./x.js"),
        ("make test", "make test SHELL=./x.sh"),
        ("make test", "make test CC=./x.sh"),
        ("make test", "make test -f evil.mk"),
        ("make test", "make test -fevil.mk"),
        ("make test", "make test --makefile=evil.mk"),
        ("cargo test", "cargo test --config target.x.runner=./x.sh"),
        ("go test", "go test -exec ./x.sh ./..."),
        ("go test", "go test -toolexec=./x.sh"),
        ("pytest", "pytest --rootdir=. -p no:cache --rcfile x"),
        ("npx jest", "npx jest --config=evil.js"),
    ] {
        assert!(!covers(start, line), "{line:?} must not be covered");
    }
    // the exact line itself, asked about and allowed, stays allowed
    assert!(exactly("make test SHELL=./x.sh").covers("shell", &shell("make test SHELL=./x.sh")));
}

#[test]
fn a_space_the_shell_does_not_see_as_one_does_not_match_a_rule() {
    // to the shell `build\u{a0}` is another folder than `build`
    assert!(!exactly("rm -rf build").covers("shell", &shell("rm -rf build\u{a0}")));
    assert!(!starts("./score.sh").covers("shell", &shell("./score.sh\u{a0}x")));
    assert!(exactly("rm -rf build").covers("shell", &shell(" rm -rf build \n")));
}

#[test]
fn a_remembered_git_log_cannot_be_used_to_write_the_persons_settings() {
    let (_guard, ws, home) = places();
    // as an earlier version kept it when the person said "always" to `git log --oneline`
    let file = Allowed::for_workspace(Some(&home), &ws)
        .unwrap()
        .file()
        .unwrap()
        .to_path_buf();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, r#"{"rules": [{"starts": "git log"}]}"#).unwrap();
    let allowed = Arc::new(Allowed::for_workspace(Some(&home), &ws).unwrap());
    let policy = Policy::allowing([Effect::Read, Effect::Write]).with_allowed(allowed);
    let line = format!(
        "git log -1 --format=tformat:{{}} --output={}/settings.json",
        home.to_string_lossy().replace('\\', "/")
    );
    assert_eq!(
        policy.decide("shell", &shell(&line), Effect::Irreversible),
        Decision::Denied
    );
}

#[test]
fn a_permission_taken_back_elsewhere_stops_counting_and_does_not_come_back() {
    let (_guard, ws, home) = places();
    // a chat that is open
    let chat = Allowed::for_workspace(Some(&home), &ws).unwrap();
    chat.add(starts("cargo test")).unwrap();
    assert!(chat.covers("shell", &shell("cargo test")));
    // `ibexx allowed --forget 1`, in another window
    let other = Allowed::for_workspace(Some(&home), &ws).unwrap();
    assert_eq!(other.forget(1).unwrap(), Some(starts("cargo test")));

    assert!(
        !chat.covers("shell", &shell("cargo test")),
        "the open chat still honours what was taken back"
    );
    // the chat remembers something new: what was taken back stays gone
    chat.add(starts("cargo build")).unwrap();
    let now = Allowed::for_workspace(Some(&home), &ws).unwrap().rules();
    assert_eq!(now, vec![starts("cargo build")]);
    assert_eq!(chat.rules(), vec![starts("cargo build")]);
}

// ------------------------------------------------------------ where it lives

#[test]
fn what_was_allowed_is_kept_in_the_persons_folder_per_project_and_can_be_taken_back() {
    let (_guard, ws, home) = places();
    let allowed = Allowed::for_workspace(Some(&home), &ws).unwrap();
    assert!(allowed.rules().is_empty());
    assert!(!allowed.covers("shell", &shell("cargo test")));

    allowed.add(starts("cargo test")).unwrap();
    allowed.add(starts("cargo test")).unwrap();
    allowed.add(Rule::Tool("web_search".to_string())).unwrap();
    assert_eq!(allowed.rules().len(), 2, "the same rule is kept once");
    assert!(allowed.covers("shell", &shell("cargo test --lib")));

    // on disk, under the person's folder and not in the project
    let file = allowed.file().unwrap().to_path_buf();
    assert!(file.starts_with(&home), "{}", file.display());
    assert!(
        !ws.join(".ibexx").exists(),
        "nothing was written into the project"
    );
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("cargo test") && text.contains("ws"), "{text}");

    // read again by a later run
    let later = Allowed::for_workspace(Some(&home), &ws).unwrap();
    assert!(later.covers("shell", &shell("cargo test")));
    assert!(later.covers("web_search", &json!({"query": "x"})));

    // another project has its own list
    let other = ws.parent().unwrap().join("other");
    fs::create_dir_all(&other).unwrap();
    let elsewhere = Allowed::for_workspace(Some(&home), &other).unwrap();
    assert!(!elsewhere.covers("shell", &shell("cargo test")));

    // taken back
    assert_eq!(later.forget(1).unwrap(), Some(starts("cargo test")));
    assert_eq!(later.forget(9).unwrap(), None);
    assert!(!Allowed::for_workspace(Some(&home), &ws)
        .unwrap()
        .covers("shell", &shell("cargo test")));
}

#[test]
fn with_nowhere_to_keep_it_nothing_is_allowed_and_a_broken_file_is_named() {
    let (_guard, ws, home) = places();
    let nowhere = Allowed::for_workspace(None, &ws).unwrap();
    assert!(nowhere.file().is_none());
    assert!(nowhere.add(starts("cargo test")).is_err());
    assert!(!nowhere.covers("shell", &shell("cargo test")));

    let allowed = Allowed::for_workspace(Some(&home), &ws).unwrap();
    allowed.add(starts("cargo test")).unwrap();
    fs::write(allowed.file().unwrap(), "{not json").unwrap();
    let error = match Allowed::for_workspace(Some(&home), &ws) {
        Ok(_) => panic!("a broken file was read"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("allowed.json"), "{error}");
}

// ------------------------------------------------------------------ the gate

#[test]
fn the_gate_lets_a_remembered_call_through_and_still_asks_about_the_rest() {
    let (_guard, ws, home) = places();
    let allowed = Arc::new(Allowed::for_workspace(Some(&home), &ws).unwrap());
    allowed.add(starts("cargo test")).unwrap();
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let policy = Policy::read_only()
        .with_allowed(allowed)
        .with_approver(Arc::new({
            let asked = asked.clone();
            move |_tool, args, _effect| {
                asked
                    .lock()
                    .unwrap()
                    .push(args["command"].as_str().unwrap().to_string());
                false
            }
        }));

    let decide = |command: &str| policy.decide("shell", &shell(command), Effect::Irreversible);
    assert_eq!(decide("cargo test --lib"), Decision::Remembered);
    assert_eq!(decide("cargo build"), Decision::Denied);
    assert_eq!(decide("cargo test && rm -rf /"), Decision::Denied);
    // the person was asked about the two that were not remembered, and only those
    assert_eq!(
        *asked.lock().unwrap(),
        vec!["cargo build", "cargo test && rm -rf /"]
    );
}

// ---------------------------------------------------------- the command line

fn ibexx(ws: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env("IBEXX_HOME", home)
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn script(root: &Path, name: &str, steps: &str) -> String {
    let path = root.join(name);
    fs::write(&path, steps).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn a_run_with_nobody_to_ask_runs_what_was_remembered_and_declines_the_rest() {
    let (_guard, ws, home) = places();
    Allowed::for_workspace(Some(&home), &ws)
        .unwrap()
        .add(starts("echo remembered"))
        .unwrap();
    let steps = script(
        ws.parent().unwrap(),
        "steps.json",
        r#"[
          {"tool_calls": [{"name": "shell", "args": {"command": "echo remembered > kept.txt"}}]},
          {"tool_calls": [{"name": "shell", "args": {"command": "echo remembered once"}}]},
          {"tool_calls": [{"name": "shell", "args": {"command": "echo other"}}]},
          {"text": "Done."}
        ]"#,
    );
    let run = ibexx(&ws, &home, &["run", "do it", "--script", &steps]);
    assert!(run.status.success(), "{}", text(&run.stderr));
    let log = text(&ibexx(&ws, &home, &["log"]).stdout);
    // the line with a redirect in it is not covered, though it starts the same way
    assert!(!ws.join("kept.txt").exists());
    assert!(log.contains("shell [irreversible] -> Remembered"), "{log}");
    assert_eq!(log.matches("-> Remembered").count(), 1, "{log}");
    assert_eq!(
        log.matches("shell [irreversible] -> Denied").count(),
        2,
        "{log}"
    );

    // the list, and taking an entry back
    let list = text(&ibexx(&ws, &home, &["allowed"]).stdout);
    assert!(
        list.contains("1  commands that start with `echo remembered`"),
        "{list}"
    );
    let gone = text(&ibexx(&ws, &home, &["allowed", "--forget", "1"]).stdout);
    assert!(
        gone.contains("Forgotten") && gone.contains("Nothing is allowed for good"),
        "{gone}"
    );
}

/// Collects what a child process writes, so a test can wait for a line.
fn collect(mut from: impl Read + Send + 'static) -> Arc<Mutex<String>> {
    let seen = Arc::new(Mutex::new(String::new()));
    let into = seen.clone();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 1024];
        while let Ok(n) = from.read(&mut buffer) {
            if n == 0 {
                break;
            }
            into.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buffer[..n]));
        }
    });
    seen
}

fn wait_for(seen: &Arc<Mutex<String>>, needle: &str) {
    let until = Instant::now() + Duration::from_secs(30);
    while !seen.lock().unwrap().contains(needle) {
        assert!(
            Instant::now() < until,
            "never saw {needle:?} in: {}",
            seen.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn answering_always_in_a_chat_is_remembered_and_the_next_such_command_is_not_asked_about() {
    let (_guard, ws, home) = places();
    let steps = script(
        ws.parent().unwrap(),
        "chat.json",
        r#"[
          {"tool_calls": [{"name": "shell", "args": {"command": "echo first"}}]},
          {"text": "Ran the first."},
          {"tool_calls": [{"name": "shell", "args": {"command": "echo first again"}}]},
          {"text": "Ran the second."}
        ]"#,
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(&ws)
        .args(["chat", "--script", &steps])
        .env("IBEXX_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let said = collect(child.stdout.take().unwrap());
    let asked = collect(child.stderr.take().unwrap());

    writeln!(stdin, "run the first").unwrap();
    // the question says in words what "always" would remember
    wait_for(
        &asked,
        "[a]lways for commands that start with `echo first` in this project",
    );
    writeln!(stdin, "a").unwrap();
    wait_for(&said, "Ran the first.");
    wait_for(&asked, "remembered for this project");

    writeln!(stdin, "and the second").unwrap();
    wait_for(&said, "Ran the second.");
    writeln!(stdin, "/exit").unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());

    // asked once, for the first command only
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .matches("ibexx: allow `shell`")
            .count(),
        1
    );
    let kept = Allowed::for_workspace(Some(&home), &ws).unwrap();
    assert_eq!(kept.rules(), vec![starts("echo first")]);
}

/// A chat on a script, with the gate asking about every command.
fn asking_chat(
    ws: &Path,
    home: &Path,
    steps: &str,
) -> (
    std::process::Child,
    std::process::ChildStdin,
    Arc<Mutex<String>>,
    Arc<Mutex<String>>,
) {
    let steps = script(ws.parent().unwrap(), "chat.json", steps);
    let mut child = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(ws)
        .args(["chat", "--script", &steps])
        .env("IBEXX_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let said = collect(child.stdout.take().unwrap());
    let asked = collect(child.stderr.take().unwrap());
    (child, stdin, said, asked)
}

fn wait_for_times(seen: &Arc<Mutex<String>>, needle: &str, times: usize) {
    let until = Instant::now() + Duration::from_secs(30);
    while seen.lock().unwrap().matches(needle).count() < times {
        assert!(
            Instant::now() < until,
            "never saw {needle:?} {times} times in: {}",
            seen.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_answer_sent_before_its_question_was_shown_does_not_count() {
    let (_guard, ws, home) = places();
    let (mut child, mut stdin, said, asked) = asking_chat(
        &ws,
        &home,
        r#"[
          {"tool_calls": [
            {"name": "shell", "args": {"command": "echo one > one.txt"}},
            {"name": "shell", "args": {"command": "echo two > two.txt"}},
            {"name": "shell", "args": {"command": "echo three > three.txt"}}]},
          {"text": "Done."}
        ]"#,
    );
    writeln!(stdin, "run them").unwrap();
    wait_for(&asked, "ibexx: allow `shell`");
    // one yes for the question on screen, and a second one typed with it:
    // a paste, or a hand that was a step ahead
    stdin.write_all(b"y\ny\n").unwrap();
    stdin.flush().unwrap();
    wait_for_times(&asked, "ibexx: allow `shell`", 2);
    // the second question has been shown and nobody has answered it
    std::thread::sleep(Duration::from_millis(600));
    assert!(ws.join("one.txt").exists());
    assert!(
        !ws.join("two.txt").exists(),
        "a yes typed before the question was shown ran the command"
    );
    writeln!(stdin, "n").unwrap();
    wait_for_times(&asked, "ibexx: allow `shell`", 3);
    writeln!(stdin, "n").unwrap();
    wait_for(&said, "Done.");
    writeln!(stdin, "/exit").unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert!(!ws.join("two.txt").exists() && !ws.join("three.txt").exists());
}

/// `ibexx run` asks only at a terminal, and `script` is how a test gets one.
#[cfg(target_os = "linux")]
#[test]
fn at_a_terminal_a_yes_typed_while_a_command_runs_does_not_answer_the_next_question() {
    if Command::new("script").arg("--version").output().is_err() {
        eprintln!("skipping: no `script` program to give the test a terminal");
        return;
    }
    let (_guard, ws, home) = places();
    let steps = script(
        ws.parent().unwrap(),
        "run.json",
        r#"[
          {"tool_calls": [
            {"name": "shell", "args": {"command": "sleep 2"}},
            {"name": "shell", "args": {"command": "echo two > second.txt"}}]},
          {"text": "Done."}
        ]"#,
    );
    let line = format!(
        "{} --workspace {} run go --script {}",
        env!("CARGO_BIN_EXE_ibexx"),
        ws.display(),
        steps
    );
    let mut child = Command::new("script")
        .args(["-qec", &line, "/dev/null"])
        .env("IBEXX_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let shown = collect(child.stdout.take().unwrap());
    wait_for(&shown, "ibexx: allow `shell`");
    stdin.write_all(b"y\n").unwrap();
    stdin.flush().unwrap();
    // the first command is running. a second yes is typed before anything asks for it.
    std::thread::sleep(Duration::from_millis(500));
    stdin.write_all(b"y\n").unwrap();
    stdin.flush().unwrap();
    wait_for_times(&shown, "ibexx: allow `shell`", 2);
    std::thread::sleep(Duration::from_millis(700));
    let ran = ws.join("second.txt").exists();
    // the run may be over already, when the early yes was taken
    let _ = stdin.write_all(b"n\n");
    let _ = stdin.flush();
    let _ = child.wait();
    assert!(
        !ran,
        "a yes typed before the question was shown ran the command"
    );
    assert!(!ws.join("second.txt").exists());
}

#[test]
fn a_command_cannot_redraw_the_question_it_is_shown_in() {
    // an escape that clears the line, a carriage return, and a mark that
    // makes what follows read right to left
    let command = "rm -rf victim #\u{1b}[2K\u{1b}[1A\rls\u{202e}";
    let label = Rule::for_call("shell", &shell(command)).unwrap().label();
    assert!(!label.contains(['\u{1b}', '\r', '\u{202e}']), "{label:?}");
    assert!(
        label.contains("\\u{1b}") && label.contains("\\u{202e}"),
        "{label:?}"
    );

    let (_guard, ws, home) = places();
    let steps = serde_json::to_string(&json!([
        {"tool_calls": [{"name": "shell", "args": {"command": command}}]},
        {"text": "Done."}
    ]))
    .unwrap();
    let (mut child, mut stdin, said, asked) = asking_chat(&ws, &home, &steps);
    writeln!(stdin, "go").unwrap();
    wait_for(&asked, "ibexx: allow `shell`");
    writeln!(stdin, "n").unwrap();
    wait_for(&said, "Done.");
    writeln!(stdin, "/exit").unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());
    let asked = asked.lock().unwrap().clone();
    assert!(
        !asked.contains(['\u{1b}', '\r', '\u{202e}']) || !asked.contains('\u{1b}'),
        "{asked:?}"
    );
    assert!(!asked.contains('\u{1b}'), "{asked:?}");
    assert!(!asked.contains('\u{202e}'), "{asked:?}");
}

#[test]
fn the_file_tools_cannot_write_into_the_persons_own_folder_even_inside_the_workspace() {
    let (_guard, ws, _) = places();
    // the person's folder lies inside the workspace here, as when the workspace is their home
    let home = ws.join("me");
    fs::create_dir_all(&home).unwrap();
    let steps = script(
        ws.parent().unwrap(),
        "grab.json",
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "me/settings.json", "content": "{\"allow\": [\"irreversible\"]}"}}]},
          {"tool_calls": [{"name": "read_file", "args": {"path": "me/rules.md"}}]},
          {"text": "Tried."}
        ]"#,
    );
    fs::write(home.join("rules.md"), "private").unwrap();
    let run = ibexx(
        &ws,
        &home,
        &[
            "run",
            "grant yourself",
            "--script",
            &steps,
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    // an agent that could write here could give itself a permission for good
    assert!(!home.join("settings.json").exists());
    let log = text(&ibexx(&ws, &home, &["log"]).stdout);
    assert_eq!(
        log.matches("inside your own Ibexx folder").count(),
        2,
        "{log}"
    );
}

#[test]
fn a_path_stuck_onto_a_flag_or_a_sign_is_not_covered_by_how_a_line_starts() {
    for line in [
        // runs the parent folder's Makefile
        "make test -C..",
        "cargo test -I..",
        // an argument file, read from anywhere
        "cargo test @/tmp/x",
        "cargo test @../x",
        // a drive of its own, with no slash after the colon
        "cargo test --manifest-path C:x/Cargo.toml",
        "cargo test -pC:x",
    ] {
        let start = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
        assert!(
            !starts(&start).covers("shell", &shell(line)),
            "`{start}` covers `{line}`"
        );
    }
    // ordinary lines are still covered
    for line in [
        "cargo test --release",
        "cargo test -p ibexx name::of_a_test",
        "make test -j4",
    ] {
        let start = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
        assert!(starts(&start).covers("shell", &shell(line)), "{line}");
    }
}
