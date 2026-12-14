//! What a folder's change holds that a person would want to know of, found
//! in the files against a save point, with no model asked.

use ibexx::noticed::{packages, since, Noticed};
use ibexx::snapshot::Store;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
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

fn found(list: &[Noticed]) -> Vec<(String, String)> {
    list.iter()
        .map(|n| (n.kind.clone(), n.thing.clone()))
        .collect()
}

#[test]
fn a_manifest_names_its_packages_whatever_kind_it_is() {
    let names = |path: &str, text: &str| {
        packages(path, text)
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(
            "web/package.json",
            r#"{"name": "app", "scripts": {"build": "next build"}, "dependencies": {"react": "^19"}, "devDependencies": {"vitest": "1"}}"#
        ),
        vec!["react", "vitest"]
    );
    assert_eq!(
        names(
            "Cargo.toml",
            "[package]\nname = \"x\"\nversion = \"1\"\n\n[dependencies]\nserde = \"1\"\nregex = { version = \"1\" }\n\n[dev-dependencies]\ntempfile = \"3\"\n\n[dependencies.toml]\nversion = \"0.8\"\n"
        ),
        vec!["regex", "serde", "tempfile", "toml"]
    );
    assert_eq!(
        names(
            "requirements.txt",
            "# pinned\nrequests>=2.0\nNumPy==2.1 ; python_version > '3.9'\n-r other.txt\n"
        ),
        vec!["numpy", "requests"]
    );
    assert_eq!(
        names(
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = [\n  \"httpx>=0.27\",\n  \"rich\",\n]\n\n[tool.poetry.dependencies]\npython = \"^3.11\"\nclick = \"8\"\n"
        ),
        vec!["click", "httpx", "rich"]
    );
    assert_eq!(
        names("go.mod", "module x\n\ngo 1.22\n\nrequire (\n\tgithub.com/a/b v1.0.0\n)\nrequire golang.org/x/c v0.1.0\n"),
        vec!["github.com/a/b", "golang.org/x/c"]
    );
    assert!(packages("src/main.rs", "fn main() {}").is_none());
}

#[test]
fn a_new_package_a_stub_and_a_weakened_test_are_found_in_the_files() {
    let (_dir, ws) = workspace();
    write(&ws, "package.json", r#"{"dependencies": {"react": "^19"}}"#);
    write(
        &ws,
        "src/report.ts",
        "export function exportCsv() {\n  return rows;\n}\n",
    );
    write(
        &ws,
        "tests/test_report.py",
        "def test_rows():\n    assert len(rows) == 3\n    assert rows[0] == 'a'\n",
    );
    write(&ws, "notes.md", "old\n");
    write(&ws, "tests/test_old.py", "def test_x():\n    assert True\n");
    let store = Store::for_workspace(&ws).unwrap();
    let start = store.snapshot(&ws).unwrap();

    // a package added, a version bumped, and a lock file rewritten
    write(
        &ws,
        "package.json",
        r#"{"dependencies": {"react": "^20", "papaparse": "^5"}}"#,
    );
    write(&ws, "package-lock.json", "{}");
    // a stub left in a new function
    write(
        &ws,
        "src/report.ts",
        "export function exportCsv() {\n  return rows;\n}\n\nexport function exportPdf() {\n  // TODO: write the PDF\n  return null;\n}\n",
    );
    // an assertion taken out of a test
    write(
        &ws,
        "tests/test_report.py",
        "def test_rows():\n    assert len(rows) == 3\n",
    );
    // a plain change, a new file, a test deleted
    write(&ws, "notes.md", "new\n");
    write(&ws, "src/csv.ts", "export const sep = ',';\n");
    fs::remove_file(ws.join("tests/test_old.py")).unwrap();

    let list = since(&store, &start, &ws).unwrap();
    let got = found(&list);
    for want in [
        ("new package", "papaparse"),
        ("stub left", "exportPdf"),
        ("test weakened", "tests/test_report.py"),
        ("test deleted", "tests/test_old.py"),
        ("new file", "src/csv.ts"),
        ("changed", "notes.md"),
    ] {
        assert!(
            got.contains(&(want.0.to_string(), want.1.to_string())),
            "{want:?} not in {got:?}"
        );
    }
    // a version bump is no new package, a lock file is not listed, and a
    // file with a finding is not listed again as merely changed
    assert!(!got.iter().any(|(_, thing)| thing == "react"), "{got:?}");
    assert!(
        !got.iter().any(|(_, thing)| thing == "package-lock.json"),
        "{got:?}"
    );
    assert!(
        !got.iter()
            .any(|(kind, thing)| kind == "changed" && thing == "src/report.ts"),
        "{got:?}"
    );
    // the findings come before the plain files, and only the plain files
    // need to be named somewhere to count as mentioned
    let first_plain = list.iter().position(|n| n.plain).unwrap();
    assert!(list[..first_plain].iter().all(|n| !n.plain));
    assert!(list[first_plain..].iter().all(|n| n.plain));
    // each finding says which file to show
    let stub = list.iter().find(|n| n.kind == "stub left").unwrap();
    assert_eq!(stub.path, "src/report.ts");
}

#[test]
fn nothing_is_found_where_nothing_worth_saying_changed() {
    let (_dir, ws) = workspace();
    write(&ws, "src/a.py", "def f():\n    return 1\n");
    write(
        &ws,
        "tests/test_a.py",
        "def test_f():\n    assert f() == 1\n",
    );
    let store = Store::for_workspace(&ws).unwrap();
    let start = store.snapshot(&ws).unwrap();
    // an ordinary change, a test that gains an assertion, a word that only
    // looks like a stub mark
    write(&ws, "src/a.py", "def f():\n    todos = []\n    return 2\n");
    write(
        &ws,
        "tests/test_a.py",
        "def test_f():\n    assert f() == 2\n    assert f() > 0\n",
    );
    let got = found(&since(&store, &start, &ws).unwrap());
    assert_eq!(
        got,
        vec![
            ("changed".to_string(), "src/a.py".to_string()),
            ("changed".to_string(), "tests/test_a.py".to_string())
        ]
    );
}
