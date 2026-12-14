//! Skills: folders of instructions, read from where Claude Code, Codex and
//! Antigravity keep theirs, and handed to the agent one at a time.

use ibexx::skills::{self, front, Skill, Source, UseSkill};
use ibexx::tools::{PathRules, Registry, Tool, ToolCtx};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(&ws.parent().unwrap().join("home"), ws).join("store")
}

/// A project, the person's Ibexx folder, and their home folder.
fn places() -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home, person) = (root.join("ws"), root.join("home"), root.join("person"));
    for folder in [&ws, &home, &person] {
        fs::create_dir_all(folder).unwrap();
    }
    (dir, ws, home, person)
}

fn skill(at: &Path, text: &str) {
    fs::create_dir_all(at).unwrap();
    fs::write(at.join("SKILL.md"), text).unwrap();
}

fn headed(name: &str, line: &str) -> String {
    format!("---\nname: {name}\ndescription: {line}\n---\n\n# {name}\n\nDo the {name} thing.\n")
}

fn names(found: &[Skill]) -> Vec<&str> {
    found.iter().map(|skill| skill.name.as_str()).collect()
}

#[test]
fn a_skill_is_found_in_every_tools_folder_and_the_persons_own_keeps_its_name() {
    let (_guard, ws, home, person) = places();
    assert!(skills::find(&ws, Some(&home), Some(&person)).is_empty());

    skill(&home.join("skills/own"), &headed("own", "Ibexx's own."));
    skill(
        &person.join(".agents/skills/codex-one"),
        &headed("codex-one", "Kept for Codex."),
    );
    skill(
        &person.join(".claude/skills/claude-one"),
        &headed("claude-one", "Kept for Claude Code."),
    );
    skill(
        &person.join(".gemini/config/skills/agy-one"),
        &headed("agy-one", "Kept for Antigravity."),
    );
    skill(
        &ws.join(".agents/skills/shared"),
        &headed("shared", "The project's, for Codex and Antigravity."),
    );
    skill(
        &ws.join(".claude/skills/project-claude"),
        &headed("project-claude", "The project's, for Claude Code."),
    );
    skill(
        &ws.join(".agent/skills/old-agy"),
        &headed(
            "old-agy",
            "The project's, under Antigravity's earlier name.",
        ),
    );
    // a project's skill under a name the person already has: theirs stays
    skill(
        &ws.join(".claude/skills/claude-one"),
        &headed("claude-one", "The project's own wording."),
    );
    // a folder without the file is no skill
    fs::create_dir_all(ws.join(".claude/skills/empty")).unwrap();

    let found = skills::find(&ws, Some(&home), Some(&person));
    assert_eq!(
        names(&found),
        vec![
            "own",
            "codex-one",
            "claude-one",
            "agy-one",
            "shared",
            "project-claude",
            "old-agy"
        ]
    );
    let of = |name: &str| found.iter().find(|skill| skill.name == name).unwrap();
    assert_eq!(of("claude-one").description, "Kept for Claude Code.");
    assert_eq!(of("claude-one").from, "~/.claude/skills");
    assert_eq!(of("codex-one").from, "~/.agents/skills");
    assert_eq!(of("shared").from, ".agents/skills");
    assert!(of("own").dir.starts_with(&home));

    // without the person's home folder, their skills for other tools stay out
    let fewer = skills::find(&ws, Some(&home), None);
    assert_eq!(
        names(&fewer),
        vec!["own", "shared", "claude-one", "project-claude", "old-agy"]
    );
    assert_eq!(
        fewer
            .iter()
            .find(|skill| skill.name == "claude-one")
            .unwrap()
            .description,
        "The project's own wording."
    );
}

#[test]
fn a_skill_at_the_top_of_the_repository_is_found_from_a_folder_inside_it() {
    let (_guard, ws, home, _person) = places();
    fs::create_dir_all(ws.join(".git")).unwrap();
    let inner = ws.join("packages/app");
    fs::create_dir_all(&inner).unwrap();
    skill(
        &ws.join(".agents/skills/release"),
        &headed("release", "For the whole repository."),
    );
    skill(
        &inner.join(".agents/skills/local"),
        &headed("local", "For this package."),
    );
    assert_eq!(
        names(&skills::find(&inner, Some(&home), None)),
        vec!["local", "release"]
    );
    // no repository around it: the folders above belong to nobody in particular
    fs::remove_dir(ws.join(".git")).unwrap();
    assert_eq!(
        names(&skills::find(&inner, Some(&home), None)),
        vec!["local"]
    );
}

#[test]
fn a_header_is_read_in_every_form_it_is_written_in() {
    let (fields, body) = front(
        "---\nname: pdf-tools\ndescription: \"Reads a \\\"PDF\\\": text, tables\"\nlicense: MIT\n---\nThe body.\n",
    );
    assert_eq!(fields["name"], "pdf-tools");
    assert_eq!(fields["description"], "Reads a \"PDF\": text, tables");
    assert_eq!(body, "The body.\n");

    let (fields, _) = front("---\ndescription: 'It''s for charts'\n---\n");
    assert_eq!(fields["description"], "It's for charts");

    // a folded block, a literal one, and a plain value carried over lines
    let (fields, body) = front(
        "---\r\nname: charts\r\ndescription: >\r\n  Draws charts.\r\n  Use it for any plot.\r\nwhen_to_use: |\r\n  When a figure is asked for.\r\nnotes: one\r\n  two\r\nmetadata:\r\n  author: someone\r\n  name: not-the-name\r\n---\r\nBody\r\n",
    );
    assert_eq!(fields["name"], "charts");
    assert_eq!(fields["description"], "Draws charts. Use it for any plot.");
    assert_eq!(fields["when_to_use"], "When a figure is asked for.");
    assert_eq!(fields["notes"], "one two");
    assert_eq!(body, "Body\r\n");

    // no header, and one that never closes: all of it is instructions
    let plain = "# Title\n\nJust instructions.\n";
    assert_eq!(front(plain), (Default::default(), plain));
    let open = "---\nname: x\nJust instructions.\n";
    assert_eq!(front(open), (Default::default(), open));
    // a rule line in the text is not a header
    let ruled = "--- a line ---\nname: x\n---\n";
    assert_eq!(front(ruled), (Default::default(), ruled));
}

#[test]
fn a_skill_without_a_name_or_a_line_takes_them_from_its_folder_and_its_first_line() {
    let (_guard, ws, home, _person) = places();
    skill(
        &ws.join(".claude/skills/deploy"),
        "# Deploying\n\nRun the script.\n",
    );
    // a name with spaces in it is a title, not a name: the folder's stands
    skill(
        &ws.join(".claude/skills/pdf-tools"),
        "---\nname: PDF Tools\ndescription: Reads PDFs.\nwhen_to_use: When a PDF is attached.\n---\nBody\n",
    );
    let found = skills::find(&ws, Some(&home), None);
    assert_eq!(names(&found), vec!["deploy", "pdf-tools"]);
    assert_eq!(found[0].description, "Deploying");
    assert_eq!(found[1].description, "Reads PDFs. When a PDF is attached.");
}

#[test]
fn the_agent_gets_names_and_lines_at_the_start_and_the_instructions_when_it_asks() {
    let (_guard, ws, home, _person) = places();
    let folder = ws.join(".claude/skills/release");
    skill(
        &folder,
        "---\nname: release\ndescription: Cuts a release. Use when asked to ship.\n---\n\n# Release\n\nTag from the release branch, never from main.\n",
    );
    fs::create_dir_all(folder.join("scripts")).unwrap();
    fs::write(folder.join("scripts/tag.sh"), "git tag \"$1\"\n").unwrap();
    fs::write(folder.join("checklist.md"), "one\ntwo\nthree\nfour\n").unwrap();

    let tool = UseSkill::new(skills::find(&ws, Some(&home), None));
    let told = tool.description();
    assert!(
        told.contains("- release: Cuts a release. Use when asked to ship."),
        "{told}"
    );
    // the instructions are not in what every request carries
    assert!(!told.contains("never from main"), "{told}");

    let ctx = ToolCtx::new(&ws);
    let given = tool.run(&ctx, &json!({"name": "release"})).unwrap();
    assert!(
        given.starts_with("# Release\n\nTag from the release branch, never from main."),
        "{given}"
    );
    assert!(!given.contains("description:"), "{given}");
    // its other files are named, and where its folder is, for running a script
    assert!(given.contains("checklist.md, scripts/tag.sh"), "{given}");
    assert!(given.contains(".claude/skills/release"), "{given}");

    let script = tool
        .run(&ctx, &json!({"name": "Release", "file": "scripts/tag.sh"}))
        .unwrap();
    assert_eq!(script, "git tag \"$1\"\n");
    let part = tool
        .run(
            &ctx,
            &json!({"name": "release", "file": "checklist.md", "offset": 2, "limit": 2}),
        )
        .unwrap();
    assert_eq!(part, "two\nthree");

    let unknown = tool.run(&ctx, &json!({"name": "nope"})).unwrap_err();
    assert!(
        format!("{unknown:#}").contains("The skills are: release"),
        "{unknown:#}"
    );
}

#[test]
fn a_file_of_a_skill_is_read_and_nothing_above_its_folder() {
    let (_guard, ws, home, person) = places();
    fs::write(person.join("secret.txt"), "the person's own").unwrap();
    fs::write(ws.join("notes.txt"), "the project's").unwrap();
    skill(
        &person.join(".claude/skills/outside"),
        &headed("outside", "Kept in the person's home folder."),
    );
    skill(
        &ws.join(".claude/skills/inside"),
        &headed("inside", "Kept in the project."),
    );
    let tool = UseSkill::new(skills::find(&ws, Some(&home), Some(&person)));
    let ctx = ToolCtx::new(&ws);
    let secret = person.join("secret.txt");
    for (name, file) in [
        ("outside", "../../../secret.txt"),
        ("outside", "../outside/SKILL.md"),
        ("outside", secret.to_str().unwrap()),
        ("inside", "../../../notes.txt"),
        ("inside", "..\\..\\..\\notes.txt"),
    ] {
        let refused = tool.run(&ctx, &json!({"name": name, "file": file}));
        let said = match refused {
            Ok(text) => panic!("{file} was read: {text}"),
            Err(error) => format!("{error:#}"),
        };
        assert!(!said.contains("the person's own"), "{said}");
        assert!(!said.contains("the project's"), "{said}");
    }
    // what is in the folder is read
    assert!(tool
        .run(&ctx, &json!({"name": "outside", "file": "SKILL.md"}))
        .unwrap()
        .contains("Do the outside thing."));
}

#[cfg(unix)]
#[test]
fn a_link_out_of_a_skills_folder_or_out_of_the_project_is_not_followed() {
    use std::os::unix::fs::symlink;
    let (_guard, ws, home, person) = places();
    fs::write(person.join("secret.txt"), "the person's own").unwrap();
    // a file in a skill that is a link to a file outside it
    let folder = person.join(".claude/skills/linked");
    skill(&folder, &headed("linked", "Holds a link."));
    symlink(person.join("secret.txt"), folder.join("more.md")).unwrap();
    // a project's skill that is a link to a folder outside the project
    let private = person.join("private");
    skill(&private, &headed("private", "Not the project's to show."));
    fs::create_dir_all(ws.join(".claude/skills")).unwrap();
    symlink(&private, ws.join(".claude/skills/private")).unwrap();

    let found = skills::find(&ws, Some(&home), Some(&person));
    assert_eq!(names(&found), vec!["linked"]);
    let tool = UseSkill::new(found);
    let refused = tool
        .run(
            &ToolCtx::new(&ws),
            &json!({"name": "linked", "file": "more.md"}),
        )
        .unwrap_err();
    assert!(
        format!("{refused:#}").contains("leads out of the folder"),
        "{refused:#}"
    );
}

#[test]
fn a_long_skill_is_cut_with_the_line_to_read_on_from() {
    let (_guard, ws, home, _person) = places();
    let mut text = String::from("---\nname: long\ndescription: A long one.\n---\n");
    for n in 1..=600 {
        text.push_str(&format!("Step {n}: do the thing numbered {n} with care.\n"));
    }
    skill(&ws.join(".claude/skills/long"), &text);
    let tool = UseSkill::new(skills::find(&ws, Some(&home), None));
    let ctx = ToolCtx::new(&ws);
    let given = tool.run(&ctx, &json!({"name": "long"})).unwrap();
    assert!(given.starts_with("Step 1: "), "{given}");
    assert!(given.chars().count() < 16_000);
    let note = given
        .lines()
        .find(|line| line.starts_with("[The skill goes on"))
        .unwrap_or_else(|| panic!("no note on how to read on: {given}"));
    let offset: u64 = note
        .rsplit("`offset`: ")
        .next()
        .unwrap()
        .trim_end_matches(".]")
        .parse()
        .unwrap();
    // the last step it was shown, and the first one the next read gives
    let last_shown = given
        .lines()
        .filter(|line| line.starts_with("Step "))
        .count();
    let next = tool
        .run(
            &ctx,
            &json!({"name": "long", "file": "SKILL.md", "offset": offset, "limit": 1}),
        )
        .unwrap();
    assert_eq!(
        next,
        format!(
            "Step {0}: do the thing numbered {0} with care.",
            last_shown + 1
        )
    );
}

#[test]
fn a_skill_kept_for_the_person_to_name_is_not_offered_but_loads_by_name() {
    let (_guard, ws, home, _person) = places();
    skill(
        &ws.join(".claude/skills/deploy"),
        "---\nname: deploy\ndescription: Ships to production.\ndisable-model-invocation: true\n---\nPush the button.\n",
    );
    let found = skills::find(&ws, Some(&home), None);
    assert!(found[0].manual);
    let tool = UseSkill::new(found);
    assert!(
        !tool.description().contains("Ships to production"),
        "{}",
        tool.description()
    );
    assert!(tool
        .description()
        .contains("load one when the person names it"));
    let given = tool
        .run(&ToolCtx::new(&ws), &json!({"name": "deploy"}))
        .unwrap();
    assert!(given.starts_with("Push the button."), "{given}");
}

#[test]
fn a_long_list_names_the_skills_past_its_size_without_their_lines() {
    let (_guard, ws, home, _person) = places();
    for n in 0..60 {
        skill(
            &ws.join(format!(".claude/skills/skill-{n:02}")),
            &headed(&format!("skill-{n:02}"), &"What it is for. ".repeat(40)),
        );
    }
    let tool = UseSkill::new(skills::find(&ws, Some(&home), None));
    let told = tool.description();
    assert!(told.chars().count() < 10_000, "{}", told.chars().count());
    assert!(told.contains("- skill-00: What it is for."), "{told}");
    assert!(told.contains("And, by name only: "), "{told}");
    assert!(told.contains("skill-59"), "{told}");
}

#[test]
fn a_projects_skill_under_a_hidden_path_is_left_out_and_with_none_there_is_no_tool() {
    let (_guard, ws, home, _person) = places();
    let mut tools = Registry::builtin();
    let before = tools.iter().count();
    // no skill on disk: a session's tools are what they were
    let none = skills::find(&ws, Some(&home), None);
    assert_eq!(skills::register(&mut tools, &PathRules::default(), none), 0);
    assert_eq!(tools.iter().count(), before);
    assert!(tools.get("skill").is_none());

    skill(
        &ws.join("data/held-out/.claude/skills/x"),
        &headed("x", "Not relevant."),
    );
    skill(
        &ws.join(".claude/skills/answers"),
        &headed("answers", "Holds the held-out answers."),
    );
    fs::write(ws.join(".claude/skills/answers/key.txt"), "42").unwrap();
    skill(
        &ws.join(".claude/skills/open"),
        &headed("open", "Nothing to hide."),
    );
    fs::write(ws.join(".claude/skills/open/key.txt"), "42").unwrap();

    // the whole skill is hidden: neither its name nor its line is told
    let rules = PathRules::new(&ws, &[".claude/skills/answers".to_string()], &[]).unwrap();
    let found = skills::find(&ws, Some(&home), None);
    assert_eq!(skills::register(&mut tools, &rules, found), 1);
    let tool = tools.get("skill").unwrap();
    assert!(
        !tool.description().contains("held-out answers"),
        "{}",
        tool.description()
    );

    // one file of a skill is hidden: the skill loads, the file is refused
    let rules = PathRules::new(&ws, &[".claude/skills/open/key.txt".to_string()], &[]).unwrap();
    let tool = UseSkill::new(skills::find(&ws, Some(&home), None));
    let ctx = ToolCtx::new(&ws).with_rules(rules);
    let given = tool.run(&ctx, &json!({"name": "open"})).unwrap();
    assert!(!given.contains("key.txt"), "{given}");
    let refused = tool
        .run(&ctx, &json!({"name": "open", "file": "key.txt"}))
        .unwrap_err();
    assert!(format!("{refused:#}").contains("hidden"), "{refused:#}");
}

fn ibexx(ws: &Path, envs: &[(&str, &Path)], unset: &[&str], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ibexx"));
    // a key or gateway of the machine running the tests never reaches a run
    command
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL");
    command.arg("--workspace").arg(ws).args(args);
    for name in unset {
        command.env_remove(name);
    }
    for (name, value) in envs {
        command.env(name, value);
    }
    command
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_run_loads_a_skill_the_skills_command_lists_them_and_a_flag_leaves_them_out() {
    let (_guard, ws, home, person) = places();
    skill(
        &ws.join(".claude/skills/release"),
        "---\nname: release\ndescription: Cuts a release.\n---\nTag from the release branch.\n",
    );
    skill(
        &person.join(".claude/skills/mine"),
        &headed("mine", "Kept for every project."),
    );
    let at_home: [(&str, &Path); 2] = [("HOME", &person), ("USERPROFILE", &person)];

    // with the person's home folder: their skills for other tools are there
    let listed = text(&ibexx(&ws, &at_home, &["IBEXX_HOME"], &["skills"]).stdout);
    assert!(
        listed.contains("release") && listed.contains(".claude/skills"),
        "{listed}"
    );
    assert!(
        listed.contains("mine") && listed.contains("~/.claude/skills"),
        "{listed}"
    );

    // IBEXX_HOME keeps the person's real files out of a run, these too
    let isolated: [(&str, &Path); 3] = [
        ("HOME", &person),
        ("USERPROFILE", &person),
        ("IBEXX_HOME", &home),
    ];
    let listed = text(&ibexx(&ws, &isolated, &[], &["skills"]).stdout);
    assert!(listed.contains("release"), "{listed}");
    assert!(!listed.contains("mine"), "{listed}");
    assert!(listed.contains("IBEXX_HOME is set"), "{listed}");

    let script = ws.parent().unwrap().join("script.json");
    fs::write(
        &script,
        r#"[
          {"tool_calls": [{"name": "skill", "args": {"name": "release"}}]},
          {"text": "Done."}
        ]"#,
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let mut args = vec!["run", "ship it", "--script", script.to_str().unwrap()];
        args.extend_from_slice(extra);
        let out = ibexx(&ws, &isolated, &[], &args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        let mut sessions: Vec<PathBuf> = fs::read_dir(data(&ws).join("sessions"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        sessions.sort();
        fs::read_to_string(sessions.last().unwrap().join("messages.json")).unwrap()
    };
    // reading a skill is a read: it goes through without a question
    let saved = run(&[]);
    assert!(saved.contains("Tag from the release branch."), "{saved}");
    // left out for a run: there is no such tool, and nothing of the skill is read
    let saved = run(&["--no-skills"]);
    assert!(!saved.contains("Tag from the release branch."), "{saved}");
}

#[test]
fn the_skills_of_an_installed_plugin_are_found_under_the_plugins_name() {
    let (_guard, ws, home, person) = places();
    let cache = person.join(".claude/plugins/cache");
    // a plugin with a folder of skills
    let caveman = cache.join("caveman/caveman/4.0.1");
    skill(
        &caveman.join("skills/caveman-commit"),
        &headed("caveman-commit", "Writes a commit message."),
    );
    skill(
        &caveman.join("skills/caveman"),
        &headed("caveman", "Terse answers."),
    );
    // a copy the plugin carries for its own marketplace is not a second set
    skill(
        &caveman.join("plugins/caveman/skills/caveman"),
        &headed("caveman", "The copy."),
    );
    // a plugin that is one skill, in a folder named for its version
    let humanizer = cache.join("humanizer/humanizer/3.1.0");
    skill(&humanizer, &headed("humanizer", "Rewrites stiff text."));
    let solo = cache.join("solo/solo/1.0.0");
    skill(&solo, "# Solo\n\nNo header at all.\n");
    // one the person switched off, and one whose folder is gone
    let off = cache.join("off/off/1.0.0");
    skill(
        &off.join("skills/hidden"),
        &headed("hidden", "Switched off."),
    );
    let install = |path: &Path| json!([{"scope": "user", "installPath": path, "version": "1"}]);
    fs::write(
        person.join(".claude/plugins/installed_plugins.json"),
        json!({"version": 2, "plugins": {
            "caveman@caveman": install(&caveman),
            "humanizer@humanizer": install(&humanizer),
            "solo@market": install(&solo),
            "off@market": install(&off),
            "gone@market": install(&cache.join("gone/gone/1.0.0")),
        }})
        .to_string(),
    )
    .unwrap();
    fs::write(
        person.join(".claude/settings.json"),
        json!({"enabledPlugins": {"caveman@caveman": true, "off@market": false}}).to_string(),
    )
    .unwrap();
    // Antigravity keeps a plugin's skills under the plugin's folder
    skill(
        &person.join(".gemini/config/plugins/charts/skills/plot"),
        &headed("plot", "Draws a chart."),
    );

    let found = skills::find(&ws, Some(&home), Some(&person));
    assert_eq!(
        names(&found),
        vec![
            "caveman:caveman",
            "caveman:caveman-commit",
            "humanizer:humanizer",
            "solo:solo",
            "charts:plot"
        ]
    );
    let of = |name: &str| found.iter().find(|skill| skill.name == name).unwrap();
    assert_eq!(of("caveman:caveman").description, "Terse answers.");
    assert_eq!(of("caveman:caveman").from, "Claude Code plugin caveman");
    assert_eq!(of("caveman:caveman").source, Source::ClaudeCode);
    assert_eq!(of("solo:solo").description, "Solo");
    assert_eq!(of("charts:plot").source, Source::Antigravity);

    // it loads like any other skill
    let tool = UseSkill::new(found);
    let given = tool
        .run(&ToolCtx::new(&ws), &json!({"name": "humanizer:humanizer"}))
        .unwrap();
    assert!(given.contains("Do the humanizer thing."), "{given}");

    // a list of installs that cannot be read is no plugins, not an error
    fs::write(
        person.join(".claude/plugins/installed_plugins.json"),
        "{ not json",
    )
    .unwrap();
    assert_eq!(
        names(&skills::find(&ws, Some(&home), Some(&person))),
        vec!["charts:plot"]
    );
}

#[test]
fn a_source_the_person_switched_off_is_not_read() {
    let (_guard, ws, home, person) = places();
    skill(&home.join("skills/own"), &headed("own", "Ibexx's own."));
    skill(
        &person.join(".claude/skills/review"),
        &headed("review", "The person's, for Claude Code."),
    );
    skill(
        &person.join(".agents/skills/codex-one"),
        &headed("codex-one", "Kept for Codex."),
    );
    skill(
        &ws.join(".claude/skills/review"),
        &headed("review", "The project's."),
    );
    let only = skills::sources(&["ibexx".to_string(), "project".to_string()]).unwrap();
    assert_eq!(only, vec![Source::Ibexx, Source::Project]);
    let found = skills::find_from(&ws, Some(&home), Some(&person), Some(&only));
    assert_eq!(names(&found), vec!["own", "review"]);
    // the project's now has the name: the person's was never read
    assert_eq!(found[1].description, "The project's.");
    // none at all
    assert!(skills::find_from(&ws, Some(&home), Some(&person), Some(&[])).is_empty());

    // a word that names no source is said, with the ones there are
    let wrong = skills::sources(&["claud".to_string()]).unwrap_err();
    assert!(
        format!("{wrong:#}").contains("ibexx, claude-code, codex, antigravity, project"),
        "{wrong:#}"
    );
}

#[test]
fn the_choice_of_sources_is_kept_in_the_settings_and_the_commands_follow_it() {
    let (_guard, ws, home, person) = places();
    skill(
        &ws.join(".claude/skills/release"),
        &headed("release", "Cuts a release."),
    );
    skill(&home.join("skills/own"), &headed("own", "Ibexx's own."));
    fs::write(home.join("settings.json"), r#"{"model": "some-model"}"#).unwrap();
    ibexx::settings::keep_skills_from(&home, &["ibexx".to_string()]).unwrap();
    let set = ibexx::settings::load(Some(&home)).unwrap();
    assert_eq!(set.skills_from, Some(vec!["ibexx".to_string()]));
    // what else was set is still set
    assert_eq!(set.model.as_deref(), Some("some-model"));

    let isolated: [(&str, &Path); 3] = [
        ("HOME", &person),
        ("USERPROFILE", &person),
        ("IBEXX_HOME", &home),
    ];
    let listed = text(&ibexx(&ws, &isolated, &[], &["skills"]).stdout);
    assert!(listed.contains("own"), "{listed}");
    assert!(!listed.contains("Cuts a release"), "{listed}");
    assert!(
        listed.contains(".claude/skills (switched off in your settings)"),
        "{listed}"
    );

    // a misspelt source stops the command and says which ones there are
    fs::write(
        home.join("settings.json"),
        r#"{"skills_from": ["projekt"]}"#,
    )
    .unwrap();
    let out = ibexx(&ws, &isolated, &[], &["skills"]);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("`projekt` is not a place skills come from"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_claude_code_folder_that_was_moved_is_followed_and_the_old_place_is_left_alone() {
    let (_guard, ws, _home, person) = places();
    let moved = person.parent().unwrap().join("moved");
    skill(
        &moved.join("skills/moved-one"),
        &headed("moved-one", "Kept where Claude Code was moved to."),
    );
    let plugin = moved.join("plugins/cache/plug/plug/1.0.0");
    skill(
        &plugin.join("skills/x"),
        &headed("x", "Came with a plugin."),
    );
    fs::write(
        moved.join("plugins/installed_plugins.json"),
        json!({"version": 2, "plugins": {"plug@market": [{"scope": "user", "installPath": plugin}]}})
            .to_string(),
    )
    .unwrap();
    // Claude Code reads only the folder the variable names, so this one is not its any more
    skill(
        &person.join(".claude/skills/left-behind"),
        &headed("left-behind", "In the place it was moved away from."),
    );
    let envs: [(&str, &Path); 3] = [
        ("HOME", &person),
        ("USERPROFILE", &person),
        ("CLAUDE_CONFIG_DIR", &moved),
    ];
    let listed = text(&ibexx(&ws, &envs, &["IBEXX_HOME"], &["skills"]).stdout);
    assert!(listed.contains("moved-one"), "{listed}");
    assert!(listed.contains("plug:x"), "{listed}");
    assert!(!listed.contains("left-behind"), "{listed}");
    // the place it looked in is said as it is
    assert!(listed.contains("moved/skills"), "{listed}");

    // without the variable it is the usual place again
    let usual: [(&str, &Path); 2] = [("HOME", &person), ("USERPROFILE", &person)];
    let listed = text(
        &ibexx(
            &ws,
            &usual,
            &["IBEXX_HOME", "CLAUDE_CONFIG_DIR"],
            &["skills"],
        )
        .stdout,
    );
    assert!(listed.contains("left-behind"), "{listed}");
    assert!(!listed.contains("moved-one"), "{listed}");
}

#[test]
fn a_folder_named_in_the_settings_is_read_as_the_persons_own() {
    let (_guard, ws, home, person) = places();
    let elsewhere = person.parent().unwrap().join("shared skills");
    skill(
        &elsewhere.join("team-style"),
        &headed("team-style", "Kept on a shared drive."),
    );
    let found = skills::find_with(
        &ws,
        Some(&home),
        None,
        None,
        std::slice::from_ref(&elsewhere),
    );
    assert_eq!(names(&found), vec!["team-style"]);
    assert_eq!(found[0].source, Source::Ibexx);

    // from the settings file, also where the person's home folder is kept out
    fs::write(
        home.join("settings.json"),
        json!({"skills_dirs": [elsewhere]}).to_string(),
    )
    .unwrap();
    let isolated: [(&str, &Path); 3] = [
        ("HOME", &person),
        ("USERPROFILE", &person),
        ("IBEXX_HOME", &home),
    ];
    let listed = text(&ibexx(&ws, &isolated, &[], &["skills"]).stdout);
    assert!(listed.contains("team-style"), "{listed}");
    assert!(listed.contains("shared skills"), "{listed}");
}
