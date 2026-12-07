//! The person's own slash commands: where they are read from and what they
//! stand for.

use ibexx::commands::{expand, find, message_for};
use ibexx::skills::{Skill, Source};
use std::fs;
use std::path::PathBuf;

#[test]
fn what_was_typed_goes_where_the_text_says_or_after_it() {
    assert_eq!(
        expand("Review $ARGUMENTS now.", "a.rs b.rs"),
        "Review a.rs b.rs now."
    );
    assert_eq!(expand("Move $1 to $2.", "a.rs b.rs"), "Move a.rs to b.rs.");
    assert_eq!(expand("Move $1 to $2.", "a.rs"), "Move a.rs to .");
    assert_eq!(expand("Tidy up.", "the tests"), "Tidy up.\n\nthe tests");
    assert_eq!(expand("Tidy up.", ""), "Tidy up.");
    assert_eq!(
        expand("---\ndescription: x\n---\nBody $ARGUMENTS", "here"),
        "Body here"
    );
}

#[test]
fn the_persons_own_commands_come_first_and_the_chats_names_stay_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (ws, home) = (dir.path().join("ws"), dir.path().join("home"));
    fs::create_dir_all(home.join("commands/team")).unwrap();
    fs::create_dir_all(ws.join(".claude/commands")).unwrap();
    fs::write(home.join("commands/fix.md"), "# Fix it\nFix $ARGUMENTS.").unwrap();
    // one level down, as Claude Code groups them
    fs::write(home.join("commands/team/ship.md"), "Ship it.").unwrap();
    fs::write(ws.join(".claude/commands/fix.md"), "Something else.").unwrap();
    fs::write(ws.join(".claude/commands/help.md"), "Not the chat's help.").unwrap();
    fs::write(ws.join(".claude/commands/notes.txt"), "not a command").unwrap();
    fs::write(ws.join(".claude/commands/bad name.md"), "no spaces").unwrap();

    let found = find(&ws, Some(&home), None, &["help"]);
    let names: Vec<&str> = found.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["fix", "ship"]);
    assert_eq!(found[0].description, "Fix it");
    assert_eq!(found[0].from, "~/.ibexx/commands");
    assert_eq!(
        message_for("/fix the parser", &found, &[]).as_deref(),
        Some("# Fix it\nFix the parser.")
    );
}

#[test]
fn a_skill_by_name_asks_the_agent_to_use_it() {
    let skill = Skill {
        name: "pdf".to_string(),
        description: "Read PDFs".to_string(),
        dir: PathBuf::from("x"),
        from: "~/.claude/skills".to_string(),
        source: Source::ClaudeCode,
        manual: true,
    };
    let skills = [skill];
    assert_eq!(
        message_for("/pdf report.pdf", &[], &skills).as_deref(),
        Some("Use the skill `pdf` for this.\n\nreport.pdf")
    );
    assert_eq!(
        message_for("/pdf", &[], &skills).as_deref(),
        Some("Use the skill `pdf` for this.")
    );
    assert_eq!(message_for("/other", &[], &skills), None);
    assert_eq!(message_for("plain words", &[], &skills), None);
}
