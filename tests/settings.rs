//! The person's settings file: read from their Ibexx folder, filled in where
//! no flag speaks, and never taken half-understood.

use ibexx::settings::{load, Settings};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(&ws.parent().unwrap().join("home"), ws).join("store")
}

fn places() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    (dir, ws, home)
}

/// The program with the person's Ibexx folder at `home`.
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

/// A script whose one step writes a file, which needs `write` to be allowed.
fn writing_script(root: &Path) -> String {
    let path = root.join("script.json");
    fs::write(
        &path,
        r#"[{"tool_calls": [{"name": "write_file", "args": {"path": "made.txt", "content": "x"}}]}, {"text": "Done."}]"#,
    )
    .unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn no_file_is_no_settings_and_a_file_is_read() {
    let (_guard, _ws, home) = places();
    assert_eq!(load(Some(&home)).unwrap(), Settings::default());
    assert_eq!(load(None).unwrap(), Settings::default());
    fs::write(home.join("settings.json"), "  ").unwrap();
    assert_eq!(load(Some(&home)).unwrap(), Settings::default());

    fs::write(
        home.join("settings.json"),
        r#"{"provider": "anthropic", "model": "claude-opus-5-5", "allow": ["read", "write"], "shorten_at": 100000}"#,
    )
    .unwrap();
    let set = load(Some(&home)).unwrap();
    assert_eq!(set.provider.as_deref(), Some("anthropic"));
    assert_eq!(set.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        set.allow,
        Some(vec!["read".to_string(), "write".to_string()])
    );
    assert_eq!(set.shorten_at, Some(100000));
}

#[test]
fn a_misspelt_key_or_broken_file_is_an_error_that_names_the_file() {
    let (_guard, ws, home) = places();
    // taken in silence, the person would think their default was set
    fs::write(
        home.join("settings.json"),
        r#"{"modle": "claude-opus-5-5"}"#,
    )
    .unwrap();
    let error = format!("{:#}", load(Some(&home)).unwrap_err());
    assert!(
        error.contains("settings.json") && error.contains("modle"),
        "{error}"
    );

    // and the program does not start a run on other defaults than were set
    let script = writing_script(ws.parent().unwrap());
    let out = ibexx(&ws, &home, &["run", "make it", "--script", &script]);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("settings.json"),
        "{}",
        text(&out.stderr)
    );

    fs::write(home.join("settings.json"), "{not json").unwrap();
    assert!(format!("{:#}", load(Some(&home)).unwrap_err()).contains("settings.json"));
}

#[test]
fn what_runs_without_asking_comes_from_the_file_and_a_flag_wins_over_it() {
    let (_guard, ws, home) = places();
    let script = writing_script(ws.parent().unwrap());

    // without settings a run may only read, so the write is declined
    let plain = ibexx(&ws, &home, &["run", "make it", "--script", &script]);
    assert!(plain.status.success(), "{}", text(&plain.stderr));
    assert!(!ws.join("made.txt").exists());

    // the person allows writes once, in their file
    fs::write(
        home.join("settings.json"),
        r#"{"allow": ["read", "write"]}"#,
    )
    .unwrap();
    let set = ibexx(&ws, &home, &["run", "make it", "--script", &script]);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert!(
        ws.join("made.txt").exists(),
        "the file's `allow` was not used"
    );

    // for one run they say otherwise: the flag wins
    fs::remove_file(ws.join("made.txt")).unwrap();
    let flag = ibexx(
        &ws,
        &home,
        &["run", "make it", "--script", &script, "--allow", "read"],
    );
    assert!(flag.status.success(), "{}", text(&flag.stderr));
    assert!(
        !ws.join("made.txt").exists(),
        "the flag did not win over the file"
    );
}

#[test]
fn the_model_and_where_it_lives_come_from_the_file_as_a_pair() {
    let (_guard, ws, home) = places();
    // nothing listens at this address, so a run that uses it fails to connect
    fs::write(
        home.join("settings.json"),
        r#"{"base_url": "http://127.0.0.1:9/v1", "model": "from-the-file"}"#,
    )
    .unwrap();

    // no flags at all: the run goes to the file's endpoint, and fails there
    // instead of asking for --model
    let out = ibexx(&ws, &home, &["run", "hello"]);
    let said = text(&out.stderr);
    assert!(!out.status.success());
    assert!(!said.contains("no model to run on"), "{said}");
    assert!(
        said.contains("127.0.0.1:9") || said.contains("calling model endpoint"),
        "{said}"
    );

    // an endpoint named on the command line is never paired with the file's model
    let out = ibexx(
        &ws,
        &home,
        &["run", "hello", "--base-url", "http://127.0.0.1:9/other"],
    );
    assert!(
        text(&out.stderr).contains("no model to run on"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn the_settings_command_says_where_the_file_is_and_what_it_sets() {
    let (_guard, ws, home) = places();
    let none = text(&ibexx(&ws, &home, &["settings"]).stdout);
    assert!(
        none.contains("settings.json") && none.contains("not there yet"),
        "{none}"
    );
    // the example it shows is itself valid settings
    let example = &none[none.find('{').unwrap()..=none.rfind('}').unwrap()];
    serde_json::from_str::<Settings>(example).unwrap();

    fs::write(
        home.join("settings.json"),
        r#"{"model": "claude-haiku-5-5"}"#,
    )
    .unwrap();
    let some = text(&ibexx(&ws, &home, &["settings"]).stdout);
    assert!(
        some.contains("claude-haiku-5-5") && !some.contains("not there yet"),
        "{some}"
    );
}

#[test]
fn a_helper_model_from_the_file_does_not_ride_along_with_an_endpoint_named_by_flag() {
    let (_guard, ws, home) = places();
    fs::write(
        home.join("settings.json"),
        r#"{"provider": "anthropic", "model": "big", "web_model": "small", "consult_model": "small"}"#,
    )
    .unwrap();
    // another endpoint for this one run. the file's helper models belong to
    // the file's endpoint, and there was no flag to leave them out.
    let out = ibexx(
        &ws,
        &home,
        &[
            "run",
            "hello",
            "--base-url",
            "http://127.0.0.1:9/v1",
            "--model",
            "local",
        ],
    );
    let said = text(&out.stderr);
    assert!(!said.contains("--web-model works with"), "{said}");
    assert!(!said.contains("--consult-model"), "{said}");
    assert!(
        said.contains("127.0.0.1:9") || said.contains("calling model endpoint"),
        "{said}"
    );
}

#[test]
fn an_effort_word_that_is_not_known_is_refused_from_the_flag_and_from_the_file() {
    let (_guard, ws, home) = places();
    let endpoint = ["--base-url", "http://127.0.0.1:9/v1", "--model", "local"];
    let mut args = vec!["run", "hello", "--effort", "extreme"];
    args.extend(endpoint);
    let said = text(&ibexx(&ws, &home, &args).stderr);
    assert!(
        said.contains("--effort takes low, medium, high, xhigh, max"),
        "{said}"
    );

    fs::write(
        home.join("settings.json"),
        r#"{"provider": "anthropic", "model": "big", "effort": "extreme"}"#,
    )
    .unwrap();
    let said = text(&ibexx(&ws, &home, &["run", "hello"]).stderr);
    assert!(said.contains("--effort takes"), "{said}");

    // a known word gets as far as the endpoint
    let mut args = vec!["run", "hello", "--effort", "high"];
    args.extend(endpoint);
    let said = text(&ibexx(&ws, &home, &args).stderr);
    assert!(
        said.contains("127.0.0.1:9") || said.contains("calling model endpoint"),
        "{said}"
    );
}

#[test]
fn helpers_and_planning_can_run_on_other_models_of_an_openai_style_endpoint() {
    let (_guard, ws, home) = places();
    let out = ibexx(
        &ws,
        &home,
        &[
            "run",
            "hello",
            "--base-url",
            "http://127.0.0.1:9/v1",
            "--model",
            "local",
            "--consult-model",
            "local-small",
            "--plan-model",
            "local-big",
        ],
    );
    let said = text(&out.stderr);
    assert!(
        !said.contains("works with --provider anthropic only"),
        "{said}"
    );
    assert!(
        said.contains("127.0.0.1:9") || said.contains("calling model endpoint"),
        "{said}"
    );
}

#[test]
fn gemini_is_a_provider_and_refuses_an_effort_it_does_not_have() {
    let (_guard, ws, home) = places();
    let at = [
        "--provider",
        "gemini",
        "--base-url",
        "http://127.0.0.1:9/v1",
        "--model",
        "g",
    ];
    let mut args = vec!["run", "hello", "--effort", "max"];
    args.extend(at);
    let said = text(&ibexx(&ws, &home, &args).stderr);
    assert!(
        said.contains("Gemini takes --effort low, medium, high or xhigh"),
        "{said}"
    );

    let mut args = vec!["run", "hello", "--effort", "high"];
    args.extend(at);
    let said = text(&ibexx(&ws, &home, &args).stderr);
    assert!(!said.contains("--provider takes"), "{said}");
    assert!(
        said.contains("127.0.0.1:9") || said.contains("calling model endpoint"),
        "{said}"
    );
}

#[test]
fn tool_servers_from_the_file_can_be_left_out_for_one_run() {
    let (_guard, ws, home) = places();
    fs::write(ws.join("secret.txt"), "held out").unwrap();
    fs::write(
        home.join("settings.json"),
        r#"{"mcp": ["broken=ibexx-test-no-such-program-xyz"]}"#,
    )
    .unwrap();
    let endpoint = ["--base-url", "http://127.0.0.1:9/v1", "--model", "local"];
    let reached =
        |said: &str| said.contains("127.0.0.1:9") || said.contains("calling model endpoint");

    // said on the command line
    let mut args = vec!["run", "hello", "--mcp", "none"];
    args.extend(endpoint);
    let said = text(&ibexx(&ws, &home, &args).stderr);
    assert!(reached(&said), "{said}");

    // a run with a hidden path takes no tool servers. the file's are left
    // out and said so: before this the run could not be started at all.
    let mut args = vec!["run", "hello", "--hide", "secret.txt"];
    args.extend(endpoint);
    let said = text(&ibexx(&ws, &home, &args).stderr);
    assert!(reached(&said), "{said}");
    assert!(said.contains("left out"), "{said}");
}

#[test]
fn a_climb_can_always_write_whatever_the_file_allows() {
    let (_guard, ws, home) = places();
    fs::write(home.join("settings.json"), r#"{"allow": ["read"]}"#).unwrap();
    fs::write(ws.join("score.txt"), "1\n").unwrap();
    let script = writing_script(ws.parent().unwrap());
    // the score command runs in `sh` on every system
    let score = "cat score.txt";
    let out = ibexx(
        &ws,
        &home,
        &[
            "climb",
            "make it",
            "--score",
            score,
            "--attempts",
            "1",
            "--script",
            &script,
        ],
    );
    let said = format!("{}{}", text(&out.stdout), text(&out.stderr));
    // an attempt that may not write changes nothing, and the climb said nothing of why
    assert!(!said.contains("Declined"), "{said}");
    let log = fs::read_dir(data(&ws).join("sessions"))
        .map(|dirs| {
            dirs.filter_map(|dir| fs::read_to_string(dir.ok()?.path().join("events.jsonl")).ok())
                .collect::<String>()
        })
        .unwrap_or_default();
    assert!(
        log.contains(r#""decision":"auto_allowed""#) && !log.contains(r#""decision":"denied""#),
        "{log}"
    );
}

#[test]
fn the_settings_file_can_say_how_a_long_conversation_is_shortened() {
    let set: ibexx::settings::Settings =
        serde_json::from_str(r#"{"shorten_at": 100000, "shorten_by": "tools"}"#).unwrap();
    assert_eq!(set.shorten_at, Some(100000));
    assert_eq!(set.shorten_by.as_deref(), Some("tools"));
    assert_eq!(
        set.shorten_by.unwrap().parse::<ibexx::agent::ShortenBy>(),
        Ok(ibexx::agent::ShortenBy::Tools)
    );
}

#[test]
fn a_conversation_is_shortened_past_a_hundred_thousand_tokens_unless_told_otherwise() {
    use ibexx::settings::shorten_at;
    assert_eq!(shorten_at(None, None), Some(500_000));
    // the settings file, then what is said for one run
    assert_eq!(shorten_at(None, Some(250_000)), Some(250_000));
    assert_eq!(shorten_at(Some(50_000), Some(250_000)), Some(50_000));
    // 0 is never, from either place
    assert_eq!(shorten_at(None, Some(0)), None);
    assert_eq!(shorten_at(Some(0), Some(250_000)), None);
}

#[test]
fn a_settings_file_that_starts_with_a_byte_order_mark_reads_as_it_would_without() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    // as Windows PowerShell writes a file: the mark, then the text
    std::fs::write(home.join("settings.json"), "\u{feff}{\"topo\": false}\n").unwrap();
    let set = ibexx::settings::load(Some(home)).unwrap();
    assert_eq!(set.topo, Some(false));
    // the mark alone is an empty file, not a broken one
    std::fs::write(home.join("settings.json"), "\u{feff}\n").unwrap();
    assert!(ibexx::settings::load(Some(home)).unwrap().topo.is_none());
}
