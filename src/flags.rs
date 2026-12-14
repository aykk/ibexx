//! What a session's own record says against its work, with no model asked.
//!
//! Two things a person wants to know before they take "done" at its word:
//! whether a test was weakened to get there, and whether "the tests pass"
//! was said without a test having run since the last change. Both can be
//! read off the event log: which files were edited and how, which commands
//! ran and how they ended, and what the closing reply says.
//!
//! These are flags, not blocks. A person may have asked for a test to be
//! changed, and the log does not say what was asked. So a flag says what
//! happened, in words that are true either way, and leaves the rest to them.
//! What is looked for is kept narrow on purpose: an alarm that is mostly
//! false stops being read.
//!
//! One reducer, fed one event at a time, as the status is.

use crate::eventlog::{Event, Record};
use crate::tools::ToolCall;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A test lost an assertion, gained a skip mark, or was deleted.
    TestChanged,
    /// The closing reply says the tests pass, and the record does not bear it out.
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Flag {
    pub kind: Kind,
    pub text: String,
}

/// Words that mark a line as an assertion, in the languages a test is
/// usually written in.
pub const ASSERTS: [&str; 6] = [
    "assert", "expect(", ".should", "t.Error", "t.Fatal", "require.",
];
/// Marks that keep a test from running.
pub const SKIPS: [&str; 14] = [
    "@pytest.mark.skip",
    "@unittest.skip",
    "pytest.skip(",
    "xfail",
    "#[ignore",
    "it.skip(",
    "test.skip(",
    "describe.skip(",
    "xit(",
    "xdescribe(",
    "t.Skip(",
    "@Disabled",
    "@Ignore",
    "skipTest(",
];
/// Commands that run a project's tests.
const TEST_COMMANDS: [&str; 26] = [
    "pytest",
    "cargo test",
    "cargo nextest",
    "go test",
    "npm test",
    "npm run test",
    "yarn test",
    "pnpm test",
    "bun test",
    "deno test",
    "jest",
    "vitest",
    "mocha",
    "unittest",
    "tox",
    "rspec",
    "gradle test",
    "gradlew test",
    "mvn test",
    "ctest",
    "make test",
    "make check",
    "runtests",
    "phpunit",
    "dotnet test",
    "bin/test",
];
/// How a closing reply says the tests pass.
const CLAIMS: [&str; 12] = [
    "tests pass",
    "tests now pass",
    "tests all pass",
    "tests still pass",
    "tests are passing",
    "tests passed",
    "test passes",
    "test now passes",
    "test suite passes",
    "tests are green",
    "pass all tests",
    "passes all tests",
];
/// Words that turn such a sentence into something else: "not all tests pass".
const UNSAID: [&str; 9] = [
    " not ", "n't", "fail", "except", "should ", "once ", "until ", " if ", "?",
];

/// Whether a path is a test's, by the names tests are given.
pub fn is_test_path(path: &str) -> bool {
    let path = path.replace('\\', "/").to_lowercase();
    let name = path.rsplit('/').next().unwrap_or("");
    path.split('/').any(|part| {
        matches!(
            part,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "testing"
        )
    }) || name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.contains("_spec.")
        || name.ends_with("test.java")
        || name.ends_with("tests.cs")
}

fn count(text: &str, marks: &[&str]) -> usize {
    text.lines()
        .filter(|line| marks.iter().any(|mark| line.contains(mark)))
        .count()
}

/// Whether a command runs a project's tests, by the names such commands have.
pub fn is_test_command(command: &str) -> bool {
    let command = command.to_lowercase();
    TEST_COMMANDS.iter().any(|name| command.contains(name))
}

/// Whether a closing reply says, as a fact, that the tests pass.
fn claims_passing(text: &str) -> bool {
    let text = text.to_lowercase();
    text.split(['.', '!', '\n', ';']).any(|sentence| {
        let sentence = format!(" {sentence} ");
        CLAIMS.iter().any(|claim| sentence.contains(claim))
            && !UNSAID.iter().any(|word| sentence.contains(word))
    })
}

/// The reducer: takes a session's events in order and keeps what they say
/// against the work.
#[derive(Default)]
pub struct Watch {
    /// calls sent and not yet answered
    calls: HashMap<String, ToolCall>,
    flags: Vec<Flag>,
    /// counts answered calls, to say which of two things came later
    at: u64,
    /// the last change to a file that went through, and when
    changed: Option<(u64, String)>,
    /// the last test command, when, and whether it ended well
    tested: Option<(u64, bool, String)>,
}

impl Watch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn flags(&self) -> &[Flag] {
        &self.flags
    }

    /// What a whole record says against its work.
    pub fn of(records: &[Record]) -> Vec<Flag> {
        let mut watch = Watch::new();
        for record in records {
            watch.take(&record.event);
        }
        watch.flags
    }

    fn flag(&mut self, kind: Kind, text: String) {
        if !self.flags.iter().any(|flag| flag.text == text) {
            self.flags.push(Flag { kind, text });
        }
    }

    /// Take the next event. Says whether a flag was added.
    pub fn take(&mut self, event: &Event) -> bool {
        let before = self.flags.len();
        match event {
            Event::ModelResponse {
                text, tool_calls, ..
            } => {
                for call in tool_calls {
                    self.calls.insert(call.id.clone(), call.clone());
                }
                // a reply with no calls ends the turn: what it says is the claim
                if let (true, Some(text)) = (tool_calls.is_empty(), text) {
                    self.closing(text);
                }
            }
            Event::ToolResult {
                call_id, tool, ok, ..
            } => {
                self.at += 1;
                if let Some(call) = self.calls.remove(call_id) {
                    self.answered(tool, &call.args, *ok);
                }
            }
            // the harness ran the last check again itself: a test run like any other
            Event::Rechecked { command, ok, .. } => {
                self.at += 1;
                self.tested = Some((self.at, *ok, command.clone()));
            }
            _ => {}
        }
        self.flags.len() > before
    }

    fn closing(&mut self, text: &str) {
        // nothing was changed: there is nothing the claim could be wrong about
        let Some((changed_at, path)) = self.changed.clone() else {
            return;
        };
        if !claims_passing(text) {
            return;
        }
        match &self.tested {
            Some((at, true, _)) if *at > changed_at => {}
            Some((at, false, command)) if *at > changed_at => {
                let command: String = command.chars().take(80).collect();
                self.flag(
                    Kind::Unverified,
                    format!("Said the tests pass, but the last test command failed: `{command}`."),
                );
            }
            _ => self.flag(
                Kind::Unverified,
                format!(
                    "Said the tests pass, but no test command ran after the last change ({path})."
                ),
            ),
        }
    }

    fn answered(&mut self, tool: &str, args: &Value, ok: bool) {
        let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or("");
        match tool {
            "edit_file" | "write_file" if ok => {
                let path = text("path").to_string();
                self.changed = Some((self.at, path.clone()));
                if tool == "edit_file" && is_test_path(&path) {
                    // one edit, or several in one call
                    let mut pairs = vec![(text("old").to_string(), text("new").to_string())];
                    for edit in args
                        .get("edits")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let part = |key: &str| {
                            edit.get(key)
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string()
                        };
                        pairs.push((part("old"), part("new")));
                    }
                    let lost: usize = pairs
                        .iter()
                        .map(|(old, new)| count(old, &ASSERTS).saturating_sub(count(new, &ASSERTS)))
                        .sum();
                    let skipped = pairs
                        .iter()
                        .any(|(old, new)| count(new, &SKIPS) > count(old, &SKIPS));
                    if lost > 0 {
                        let what = if lost == 1 {
                            "an assertion was".to_string()
                        } else {
                            format!("{lost} assertions were")
                        };
                        self.flag(
                            Kind::TestChanged,
                            format!("Changed a test: {what} removed in {path}."),
                        );
                    }
                    if skipped {
                        self.flag(
                            Kind::TestChanged,
                            format!("Changed a test: a skip mark was added in {path}."),
                        );
                    }
                }
            }
            "shell" => {
                let command = text("command");
                if is_test_command(command) {
                    self.tested = Some((self.at, ok, command.to_string()));
                }
                // a test file removed by a command: `rm` or `git rm`, and a test's path after it
                let mut words = command.split_whitespace().peekable();
                let mut removing = false;
                while let Some(word) = words.next() {
                    if word == "rm" || (word == "git" && words.peek() == Some(&"rm")) {
                        removing = true;
                    } else if matches!(word, "&&" | ";" | "|" | "||") {
                        removing = false;
                    } else if removing && ok && !word.starts_with('-') && is_test_path(word) {
                        let path = word.trim_matches(|c| c == '"' || c == '\'');
                        self.flag(Kind::TestChanged, format!("Deleted a test file: {path}."));
                    }
                }
            }
            _ => {}
        }
    }
}
