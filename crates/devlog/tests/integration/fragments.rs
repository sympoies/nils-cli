//! Fragment layout contracts exercised through the binary and real Git.
use std::path::{Path, PathBuf};
use std::process::Output;

use nils_test_support::{bin, fixture::Fixture, tempdir::ScopedTempDir};
use pretty_assertions::assert_eq;

const INDEX: &str = "# Development log\n\nConventions.\n\n## Months\n\n";

struct Repo {
    fixture: Fixture,
    root: PathBuf,
}
impl Repo {
    fn new() -> Self {
        let fixture = Fixture::new();
        let root = fixture.temp_dir().join("repo");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        git(&fixture, &root, &["init", "-q", "-b", "main"]);
        git(&fixture, &root, &["config", "user.name", "Test Maintainer"]);
        git(
            &fixture,
            &root,
            &["config", "user.email", "maintainer@example.invalid"],
        );
        git(&fixture, &root, &["config", "commit.gpgsign", "false"]);
        git(&fixture, &root, &["config", "core.hooksPath", "/dev/null"]);
        std::fs::create_dir_all(root.join("docs/devlog")).unwrap();
        std::fs::write(root.join("docs/devlog/README.md"), INDEX).unwrap();
        commit(&fixture, &root, "Initialize log");
        Self { fixture, root }
    }
    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.root.join("docs/devlog").join(path)).unwrap()
    }
}
fn git(fixture: &Fixture, root: &Path, args: &[&str]) -> Output {
    let output = fixture
        .git_command(root)
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
fn commit(fixture: &Fixture, root: &Path, message: &str) {
    git(fixture, root, &["add", "."]);
    git(fixture, root, &["commit", "-qm", message]);
}
fn run(root: &Path, fragments: bool, args: &[&str]) -> Output {
    let fixture = Fixture::new();
    let mut command = fixture.command(bin::resolve("devlog"));
    command.current_dir(root).env_remove("DEVLOG_LAYOUT");
    if fragments {
        command.env("DEVLOG_LAYOUT", "fragments");
    }
    command.args(args).output().unwrap()
}
fn success(root: &Path, args: &[&str]) -> Output {
    let out = run(root, true, args);
    assert!(
        out.status.success(),
        "{args:?}: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}
fn new(root: &Path, title: &str, date: &str, slug: &str) {
    success(
        root,
        &[
            "new",
            "--title",
            title,
            "--date",
            date,
            "--slug",
            slug,
            "--result",
            "Shipped.",
            "--why",
            "Needed.",
            "--evidence",
            "Verified.",
        ],
    );
}
#[test]
fn fragment_new_never_changes_shared_files_and_readers_find_it() {
    let repo = Repo::new();
    // No --slug: the opt-in writer must isolate even an ordinary invocation.
    // Real evidence: readers refuse a fragment whose Evidence is a placeholder.
    success(
        &repo.root,
        &[
            "new",
            "--title",
            "Isolated change",
            "--date",
            "2020-04-20",
            "--evidence",
            "Verified.",
        ],
    );
    assert_eq!(repo.read("README.md"), INDEX);
    assert!(
        !repo.root.join("docs/devlog/2020-04.md").exists(),
        "fragment new must not create a month file"
    );
    let check = success(&repo.root, &["--format", "json", "check"]);
    let json: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(json["data"]["entry_count"], 1);
    let search = success(&repo.root, &["search", "Isolated", "--month", "2020-04"]);
    assert!(String::from_utf8_lossy(&search.stdout).contains("pending/"));
    success(&repo.root, &["index"]);
    assert!(repo.read("README.md").contains("pending/"));
    success(&repo.root, &["check"]);
}
#[test]
fn default_new_preserves_exact_output_and_file_bytes() {
    let repo = Repo::new();
    let out = run(
        &repo.root,
        false,
        &["new", "--title", "Default entry", "--date", "2020-04-20"],
    );
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "added 2020-04-20 to docs/devlog/2020-04.md\ncreated docs/devlog/2020-04.md\nupdated docs/devlog/README.md\n"
    );
    assert_eq!(
        repo.read("2020-04.md"),
        "# Development log - 2020-04\n\n## 2020-04-20 - Default entry\n\n### Result\n\n- TODO\n\n### Why / context\n\n- TODO\n\n### Evidence\n\n- TODO\n"
    );
    assert_eq!(
        repo.read("README.md"),
        "# Development log\n\nConventions.\n\n## Months\n\n- [2020-04](2020-04.md)\n"
    );
    let before = repo.read("2020-04.md");
    let out = run(
        &repo.root,
        false,
        &[
            "--format",
            "json",
            "new",
            "--title",
            "Second",
            "--date",
            "2020-04-21",
        ],
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "{\"schema_version\":\"cli.devlog.new.v1\",\"ok\":true,\"data\":{\"month\":\"2020-04\",\"date\":\"2020-04-21\",\"path\":\"docs/devlog/2020-04.md\",\"created_month_file\":false,\"index_updated\":false}}\n"
    );
    assert!(
        repo.read("2020-04.md")
            .ends_with(before.split_once("\n\n").unwrap().1)
    );
    assert!(!repo.root.join("docs/devlog/pending").exists());
}
#[test]
fn parallel_fragment_branches_merge_cleanly_in_either_order() {
    for first in ["alpha", "beta"] {
        let repo = Repo::new();
        for branch in ["alpha", "beta"] {
            git(
                &repo.fixture,
                &repo.root,
                &["checkout", "-qb", branch, "main"],
            );
            new(&repo.root, "Same title", "2020-04-20", branch);
            commit(&repo.fixture, &repo.root, "Add fragment");
        }
        git(&repo.fixture, &repo.root, &["checkout", "-q", "main"]);
        git(&repo.fixture, &repo.root, &["merge", "--no-edit", first]);
        let second = if first == "alpha" { "beta" } else { "alpha" };
        git(&repo.fixture, &repo.root, &["merge", "--no-edit", second]);
        assert_eq!(repo.read("README.md"), INDEX);
        assert!(
            repo.root
                .join("docs/devlog/pending/2020-04-20-alpha.md")
                .is_file()
        );
        assert!(
            repo.root
                .join("docs/devlog/pending/2020-04-20-beta.md")
                .is_file()
        );
        success(&repo.root, &["check"]);
    }
}
#[test]
fn fold_is_identical_in_two_clones_idempotent_and_keeps_today() {
    let repo = Repo::new();
    new(&repo.root, "Beta", "2020-04-20", "beta");
    new(&repo.root, "Alpha", "2020-04-20", "alpha");
    new(&repo.root, "Older", "2020-03-01", "older");
    let today = nils_devlog::EntryDate::today().unwrap().to_string();
    new(&repo.root, "Today", &today, "today");
    commit(&repo.fixture, &repo.root, "Pending entries");
    let copies = ScopedTempDir::with_prefix("devlog-clones-");
    let a = copies.path().join("a");
    let b = copies.path().join("b");
    for clone in [&a, &b] {
        git(
            &repo.fixture,
            copies.path(),
            &[
                "clone",
                "-q",
                repo.root.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        success(clone, &["fold"]);
        success(clone, &["check"]);
    }
    for name in ["2020-04.md", "2020-03.md", "README.md"] {
        let path = Path::new("docs/devlog").join(name);
        assert_eq!(
            std::fs::read(a.join(&path)).unwrap(),
            std::fs::read(b.join(&path)).unwrap()
        );
    }
    let month = std::fs::read_to_string(a.join("docs/devlog/2020-04.md")).unwrap();
    assert!(month.find("Alpha").unwrap() < month.find("Beta").unwrap());
    assert!(
        a.join(format!("docs/devlog/pending/{today}-today.md"))
            .exists()
    );
    let before = git(&repo.fixture, &a, &["diff"]).stdout;
    let second = success(&a, &["--format", "json", "fold"]);
    let json: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(json["data"]["folded"], 0);
    assert_eq!(git(&repo.fixture, &a, &["diff"]).stdout, before);
}
#[test]
fn check_rejects_baseline_fragment_edits_and_only_accepts_exact_fold_deletion() {
    let repo = Repo::new();
    new(&repo.root, "Original", "2020-04-20", "original");
    commit(&repo.fixture, &repo.root, "Immutable entry");
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "change"]);
    let path = repo.root.join("docs/devlog/pending/2020-04-20-original.md");
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, original.replace("Shipped.", "Edited.")).unwrap();
    let out = run(&repo.root, true, &["check"]);
    assert_eq!(out.status.code(), Some(65));
    assert!(String::from_utf8_lossy(&out.stdout).contains("fragment-modified"));
    std::fs::remove_file(&path).unwrap();
    let out = run(&repo.root, true, &["check"]);
    assert_eq!(out.status.code(), Some(65));
    assert!(String::from_utf8_lossy(&out.stdout).contains("fragment-deleted"));
    std::fs::write(&path, &original).unwrap();
    success(&repo.root, &["fold"]);
    success(&repo.root, &["check"]);
    let month = repo.root.join("docs/devlog/2020-04.md");
    let folded = std::fs::read_to_string(&month).unwrap();
    std::fs::write(month, folded.replace("Shipped.", "Edited.")).unwrap();
    assert_eq!(run(&repo.root, true, &["check"]).status.code(), Some(65));
}
#[test]
fn git_merge_driver_unions_independently_folded_entries() {
    let repo = Repo::new();
    new(&repo.root, "Shared", "2020-04-01", "shared");
    success(&repo.root, &["fold"]);
    std::fs::write(
        repo.root.join(".gitattributes"),
        "docs/devlog/????-??.md merge=devlog\n",
    )
    .unwrap();
    let binary = bin::resolve("devlog").canonicalize().unwrap();
    git(
        &repo.fixture,
        &repo.root,
        &[
            "config",
            "merge.devlog.driver",
            &format!("'{}' merge %O %A %B", binary.display()),
        ],
    );
    commit(&repo.fixture, &repo.root, "Configure driver");
    for branch in ["alpha", "beta"] {
        git(
            &repo.fixture,
            &repo.root,
            &["checkout", "-qb", branch, "main"],
        );
        new(&repo.root, branch, "2020-04-20", branch);
        success(&repo.root, &["fold"]);
        commit(&repo.fixture, &repo.root, "Fold entry");
    }
    git(&repo.fixture, &repo.root, &["checkout", "-q", "alpha"]);
    git(&repo.fixture, &repo.root, &["merge", "--no-edit", "beta"]);
    let month = repo.read("2020-04.md");
    for title in ["Shared", "alpha", "beta"] {
        assert_eq!(month.matches(&format!(" - {title}\n")).count(), 1);
    }
    success(&repo.root, &["check"]);
}

#[test]
fn generated_names_isolate_same_title_and_explicit_slug_cannot_overwrite() {
    let repo = Repo::new();
    for _ in 0..2 {
        success(
            &repo.root,
            &["new", "--title", "Same title", "--date", "2020-04-20"],
        );
    }
    assert_eq!(
        std::fs::read_dir(repo.root.join("docs/devlog/pending"))
            .unwrap()
            .count(),
        2
    );
    new(&repo.root, "Explicit", "2020-04-20", "explicit");
    let before = repo.read("pending/2020-04-20-explicit.md");
    let out = run(
        &repo.root,
        true,
        &[
            "new",
            "--title",
            "Overwrite",
            "--date",
            "2020-04-20",
            "--slug",
            "explicit",
        ],
    );
    assert!(!out.status.success());
    assert_eq!(repo.read("pending/2020-04-20-explicit.md"), before);
}
#[test]
fn fold_validates_the_entire_set_before_writing_and_today_only_is_no_op() {
    let repo = Repo::new();
    let today = nils_devlog::EntryDate::today().unwrap().to_string();
    new(&repo.root, "Today", &today, "today");
    success(&repo.root, &["fold"]);
    assert_eq!(repo.read("README.md"), INDEX);
    new(&repo.root, "Valid", "2020-04-20", "valid");
    let invalid = repo.root.join("docs/devlog/pending/2020-05-01-invalid.md");
    std::fs::write(&invalid, "not an entry\n").unwrap();
    let out = run(&repo.root, true, &["check"]);
    assert_eq!(out.status.code(), Some(65));
    assert!(String::from_utf8_lossy(&out.stdout).contains("invalid-fragment"));
    assert_eq!(run(&repo.root, true, &["fold"]).status.code(), Some(65));
    assert!(!repo.root.join("docs/devlog/2020-04.md").exists());
    assert!(
        repo.root
            .join("docs/devlog/pending/2020-04-20-valid.md")
            .exists()
    );
    assert_eq!(repo.read("README.md"), INDEX);
}
#[test]
fn check_and_fold_refuse_placeholder_evidence_fragments() {
    let repo = Repo::new();
    // Fragments with real Evidence content pass: a top-level bullet carries
    // the evidence item.
    new(&repo.root, "Real", "2020-04-20", "real");
    // A fragment whose Evidence pairs real content with an HTML comment still
    // passes: the comment is invisible in the rendered entry, the evidence is
    // not.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-24-commented-real.md"),
        "## 2020-04-24 - Commented real evidence\n\
         <!-- devlog-id: 2020-04-24-commented-real -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - Ran the gate.\n\
         \n\
         <!-- recorded green -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    success(&repo.root, &["check"]);
    // `devlog new` without --evidence renders the empty required section as a
    // `- TODO` bullet.
    success(
        &repo.root,
        &[
            "new",
            "--title",
            "Placeholder",
            "--date",
            "2020-04-21",
            "--slug",
            "placeholder",
        ],
    );
    // A hand-written fragment can leave the required section empty.
    std::fs::write(
        repo.root.join("docs/devlog/pending/2020-04-22-empty.md"),
        "## 2020-04-22 - Empty evidence\n\
         <!-- devlog-id: 2020-04-22-empty -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    // Under the strict Evidence contract a fenced block is not an evidence
    // item: the fragment whose Evidence is only a fenced block of recorded
    // output is refused like every other section without a qualifying line.
    std::fs::write(
        repo.root.join("docs/devlog/pending/2020-04-23-fenced.md"),
        "## 2020-04-23 - Fenced evidence\n\
         <!-- devlog-id: 2020-04-23-fenced -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         ```text\n\
         149 passed; 0 failed\n\
         ```\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    // Review findings on the first generation: a `TODO` bullet plus an HTML
    // comment, an Evidence section that is only an HTML comment, and an
    // ordered `1. TODO` item are all placeholder shapes. Comments are invisible
    // in the rendered entry, and an ordered marker still carries the same
    // placeholder.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-25-comment-after-todo.md"),
        "## 2020-04-25 - Comment after TODO\n\
         <!-- devlog-id: 2020-04-25-comment-after-todo -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - TODO\n\
         \n\
         <!-- looks like evidence but is invisible -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-26-comment-only.md"),
        "## 2020-04-26 - Comment only evidence\n\
         <!-- devlog-id: 2020-04-26-comment-only -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-27-ordered-todo.md"),
        "## 2020-04-27 - Ordered TODO\n\
         <!-- devlog-id: 2020-04-27-ordered-todo -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         1. TODO\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    // Both placeholder shapes are refused by the ordinary check ...
    let out = run(&repo.root, true, &["--format", "json", "check"]);
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-21-placeholder.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-22-empty.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-25-comment-after-todo.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-26-comment-only.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-27-ordered-todo.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-23-fenced.md",
    );
    // ... and by the PR ownership gate.
    let out = run(
        &repo.root,
        true,
        &[
            "--format",
            "json",
            "check",
            "--base",
            "main",
            "--fragments-only",
        ],
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-21-placeholder.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-27-ordered-todo.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-23-fenced.md",
    );
    // The whole set is refused before any fold write: no month file appears and
    // every fragment, including the valid one, stays pending.
    assert_eq!(run(&repo.root, true, &["fold"]).status.code(), Some(65));
    assert!(!repo.root.join("docs/devlog/2020-04.md").exists());
    assert!(
        repo.root
            .join("docs/devlog/pending/2020-04-20-real.md")
            .exists()
    );
    assert_eq!(repo.read("README.md"), INDEX);
}
#[test]
fn fold_refuses_each_new_placeholder_shape_until_its_evidence_is_real() {
    let repo = Repo::new();
    new(&repo.root, "Real", "2020-04-20", "real");
    // The three placeholder shapes from the first review round. Fold loads the
    // same fragments the check refuses, so each shape must be refused here by
    // name, not merely absent from a passing check.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-25-comment-after-todo.md"),
        "## 2020-04-25 - Comment after TODO\n\
         <!-- devlog-id: 2020-04-25-comment-after-todo -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - TODO\n\
         \n\
         <!-- looks like evidence but is invisible -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-26-comment-only.md"),
        "## 2020-04-26 - Comment only evidence\n\
         <!-- devlog-id: 2020-04-26-comment-only -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-27-ordered-todo.md"),
        "## 2020-04-27 - Ordered TODO\n\
         <!-- devlog-id: 2020-04-27-ordered-todo -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         1. TODO\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    // Fold refuses the set and names the first offending fragment.
    let out = run(&repo.root, true, &["fold"]);
    assert_eq!(out.status.code(), Some(65));
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("2020-04-25-comment-after-todo.md"),
        "fold refusal should name the first placeholder: {stderr}"
    );
    assert!(
        !repo.root.join("docs/devlog/2020-04.md").exists(),
        "a refused fold must not write a month file"
    );
    // Repairing the first shape moves the refusal to the next one.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-25-comment-after-todo.md"),
        "## 2020-04-25 - Comment after TODO\n\
         <!-- devlog-id: 2020-04-25-comment-after-todo -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - Ran the gate.\n\
         \n\
         <!-- recorded green -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    let out = run(&repo.root, true, &["fold"]);
    assert_eq!(out.status.code(), Some(65));
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("2020-04-26-comment-only.md"),
        "fold refusal should move to the second placeholder: {stderr}"
    );
    // ... and again to the third.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-26-comment-only.md"),
        "## 2020-04-26 - Comment only evidence\n\
         <!-- devlog-id: 2020-04-26-comment-only -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - Ran the check.\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    let out = run(&repo.root, true, &["fold"]);
    assert_eq!(out.status.code(), Some(65));
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("2020-04-27-ordered-todo.md"),
        "fold refusal should move to the ordered placeholder: {stderr}"
    );
    // With every fragment carrying real evidence, fold succeeds and writes the
    // month file.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-27-ordered-todo.md"),
        "## 2020-04-27 - Ordered TODO\n\
         <!-- devlog-id: 2020-04-27-ordered-todo -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - Ran the fold.\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    success(&repo.root, &["fold"]);
    assert!(repo.root.join("docs/devlog/2020-04.md").exists());
}
#[test]
fn check_and_fold_refuse_comment_only_list_items() {
    let repo = Repo::new();
    // Fragments with real evidence pass while the placeholder set below is
    // absent.
    new(&repo.root, "Real", "2020-04-20", "real");
    success(&repo.root, &["check"]);
    // Review finding F1: a comment-only Evidence bullet leaves a bare list
    // marker once the comment is stripped. The marker is not evidence, so
    // every marker shape the scanner treats as a list item is refused like an
    // empty section.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-28-comment-item-dash.md"),
        "## 2020-04-28 - Comment item dash\n\
         <!-- devlog-id: 2020-04-28-comment-item-dash -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-29-comment-item-star.md"),
        "## 2020-04-29 - Comment item star\n\
         <!-- devlog-id: 2020-04-29-comment-item-star -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         * <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-30-comment-item-ordered.md"),
        "## 2020-04-30 - Comment item ordered\n\
         <!-- devlog-id: 2020-04-30-comment-item-ordered -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         1. <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    // The check refuses every bare-marker shape by name ...
    let out = run(&repo.root, true, &["--format", "json", "check"]);
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-28-comment-item-dash.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-29-comment-item-star.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-04-30-comment-item-ordered.md",
    );
    // ... and so does the fold, which names the first offending fragment and
    // writes no month file.
    let out = run(&repo.root, true, &["fold"]);
    assert_eq!(out.status.code(), Some(65));
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("2020-04-28-comment-item-dash.md"),
        "fold refusal should name the first bare marker: {stderr}"
    );
    assert!(
        !repo.root.join("docs/devlog/2020-04.md").exists(),
        "a refused fold must not write a month file"
    );
}
#[test]
fn check_and_fold_accept_fenced_comment_example_before_evidence() {
    let repo = Repo::new();
    // The writer seeds docs/devlog/pending so the hand-written fragment below
    // has a directory to land in.
    new(&repo.root, "Real", "2020-04-20", "real");
    // Review finding F3: a fenced example under Why / context quotes a literal
    // comment opener. The delimiters inside the fence are example content, not
    // comment spans, so the scan keeps them and the real Evidence below the
    // fence still reads as content.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-04-28-fenced-example.md"),
        "## 2020-04-28 - Fenced comment example\n\
         <!-- devlog-id: 2020-04-28-fenced-example -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed. The refused shape, quoted as an example:\n\
         \n\
         ~~~html\n\
         <!-- recorded nothing\n\
         ~~~\n\
         \n\
         ### Evidence\n\
         \n\
         - Ran the gate.\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    success(&repo.root, &["check"]);
    success(&repo.root, &["fold"]);
    assert!(repo.root.join("docs/devlog/2020-04.md").exists());
}
#[test]
fn check_and_fold_refuse_indented_comment_only_list_items() {
    let repo = Repo::new();
    // Fragments with real evidence pass while the placeholder set below is
    // absent.
    new(&repo.root, "Real", "2020-04-20", "real");
    success(&repo.root, &["check"]);
    // Review round three: comment removal can leave an indented list marker
    // ("  - ", "\t- "), and the marker strip missed the indentation, so a
    // comment-only bullet at any indent read as content. Every marker shape
    // the scanner treats as a list item is refused at any indentation, spaces
    // or tabs, like an empty section. The fixture strings use \x20 escapes
    // because Rust line continuations remove source indentation.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-05-01-comment-item-indent-dash.md"),
        "## 2020-05-01 - Comment item indent dash\n\
         <!-- devlog-id: 2020-05-01-comment-item-indent-dash -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         \x20\x20- <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-05-02-comment-item-indent-tab.md"),
        "## 2020-05-02 - Comment item indent tab\n\
         <!-- devlog-id: 2020-05-02-comment-item-indent-tab -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         \t- <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-05-03-comment-item-indent-star.md"),
        "## 2020-05-03 - Comment item indent star\n\
         <!-- devlog-id: 2020-05-03-comment-item-indent-star -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         \x20\x20* <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-05-04-comment-item-indent-plus.md"),
        "## 2020-05-04 - Comment item indent plus\n\
         <!-- devlog-id: 2020-05-04-comment-item-indent-plus -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         \x20\x20+ <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-05-05-comment-item-indent-ordered.md"),
        "## 2020-05-05 - Comment item indent ordered\n\
         <!-- devlog-id: 2020-05-05-comment-item-indent-ordered -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         \x20\x20\x201. <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    // The check refuses every indented bare-marker shape by name ...
    let out = run(&repo.root, true, &["--format", "json", "check"]);
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-05-01-comment-item-indent-dash.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-05-02-comment-item-indent-tab.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-05-03-comment-item-indent-star.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-05-04-comment-item-indent-plus.md",
    );
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-05-05-comment-item-indent-ordered.md",
    );
    // ... and so does the fold, which names the first offending fragment and
    // writes no month file.
    let out = run(&repo.root, true, &["fold"]);
    assert_eq!(out.status.code(), Some(65));
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("2020-05-01-comment-item-indent-dash.md"),
        "fold refusal should name the first indented marker: {stderr}"
    );
    assert!(
        !repo.root.join("docs/devlog/2020-04.md").exists(),
        "a refused fold must not write a month file"
    );
    assert!(
        !repo.root.join("docs/devlog/2020-05.md").exists(),
        "a refused fold must not write a month file"
    );
}
#[test]
fn check_and_fold_refuse_indented_comment_only_items_with_crlf() {
    let repo = Repo::new();
    new(&repo.root, "Real", "2020-04-20", "real");
    success(&repo.root, &["check"]);
    // Sibling sweep: the same indented comment-only bullet with CRLF line
    // endings. The carriage return stays at the line end after comment
    // removal, and the marker strip and trim must still read the line as
    // empty.
    let fragment = "## 2020-05-07 - Comment item indent crlf\n\
         <!-- devlog-id: 2020-05-07-comment-item-indent-crlf -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         \x20\x20- <!-- recorded nothing -->\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n";
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-05-07-comment-item-indent-crlf.md"),
        fragment.replace('\n', "\r\n"),
    )
    .unwrap();
    let out = run(&repo.root, true, &["--format", "json", "check"]);
    assert_problem(
        &out,
        "invalid-fragment",
        "docs/devlog/pending/2020-05-07-comment-item-indent-crlf.md",
    );
    let out = run(&repo.root, true, &["fold"]);
    assert_eq!(out.status.code(), Some(65));
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("2020-05-07-comment-item-indent-crlf.md"),
        "fold refusal should name the CRLF fragment: {stderr}"
    );
    assert!(
        !repo.root.join("docs/devlog/2020-04.md").exists(),
        "a refused fold must not write a month file"
    );
    assert!(
        !repo.root.join("docs/devlog/2020-05.md").exists(),
        "a refused fold must not write a month file"
    );
}
#[test]
fn check_and_fold_accept_nested_list_evidence() {
    let repo = Repo::new();
    new(&repo.root, "Real", "2020-04-20", "real");
    // Positive nested-list case retained by the review: a nested bullet with
    // real content is evidence, and the indentation-tolerant marker strip
    // must not turn it into an empty section.
    std::fs::write(
        repo.root
            .join("docs/devlog/pending/2020-05-08-nested-list-evidence.md"),
        "## 2020-05-08 - Nested list evidence\n\
         <!-- devlog-id: 2020-05-08-nested-list-evidence -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         - Needed.\n\
         \n\
         ### Evidence\n\
         \n\
         - Ran the gate.\n\
         \x20\x20- Nested detail with real content.\n\
         \n\
         ### Links\n\
         \n\
         - <https://example.invalid>\n",
    )
    .unwrap();
    success(&repo.root, &["check"]);
    success(&repo.root, &["fold"]);
    assert!(repo.root.join("docs/devlog/2020-04.md").exists());
    assert!(repo.root.join("docs/devlog/2020-05.md").exists());
}
// The strict Evidence contract, enumerated once: every shape below is a row
// here, tested in both check and fold, so a sibling shape cannot hide between
// rounds. The production rule lives in `crate::entry::evidence_is_placeholder`;
// the rows are the contract.

/// One row of the Evidence shape table: a fragment whose Why / context and
/// Evidence bodies are given, and whether the shape carries real evidence.
struct EvidenceShape {
    /// Fragment slug; also the filename stem and the devlog-id.
    slug: &'static str,
    /// Why / context body; may quote delimiters as examples.
    why: &'static str,
    /// Evidence body; the judged section.
    evidence: &'static str,
    /// Write the fragment with CRLF line endings.
    crlf: bool,
    /// Include the optional Links section after Evidence. False leaves
    /// Evidence as the last section, so the entry-text right trim applies to
    /// its final line.
    links: bool,
    /// True: the shape carries real evidence (check and fold pass, the month
    /// files are written). False: placeholder (both refuse, no month file).
    accept: bool,
}

const NEEDED: &str = "- Needed.";

fn fragment_body(slug: &str, why: &str, evidence: &str, links: bool) -> String {
    let date = &slug[..10];
    let title = &slug[11..];
    let tail = if links {
        "### Links\n\n- <https://example.invalid>\n"
    } else {
        ""
    };
    format!(
        "## {date} - {title}\n\
         <!-- devlog-id: {slug} -->\n\
         \n\
         ### Result\n\
         \n\
         - Shipped.\n\
         \n\
         ### Why / context\n\
         \n\
         {why}\n\
         \n\
         ### Evidence\n\
         \n\
         {evidence}\n\
         \n\
         {tail}"
    )
}

fn run_evidence_shape(shape: &EvidenceShape) {
    let repo = Repo::new();
    new(&repo.root, "Real", "2020-04-20", "real");
    success(&repo.root, &["check"]);
    let filename = format!("{}.md", shape.slug);
    let mut body = fragment_body(shape.slug, shape.why, shape.evidence, shape.links);
    if shape.crlf {
        body = body.replace('\n', "\r\n");
    }
    std::fs::write(repo.root.join("docs/devlog/pending").join(&filename), body).unwrap();
    if shape.accept {
        let out = run(&repo.root, true, &["check"]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "check must accept {}: {}{}",
            shape.slug,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        let out = run(&repo.root, true, &["fold"]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "fold must accept {}: {}{}",
            shape.slug,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert!(
            repo.root.join("docs/devlog/2020-04.md").exists(),
            "the seeded fragment must fold: {}",
            shape.slug
        );
        assert!(
            repo.root
                .join(format!("docs/devlog/{}.md", &shape.slug[..7]))
                .exists(),
            "accepted shape {} must fold into its month file",
            shape.slug
        );
    } else {
        let out = run(&repo.root, true, &["--format", "json", "check"]);
        assert_problem(
            &out,
            "invalid-fragment",
            &format!("docs/devlog/pending/{filename}"),
        );
        let out = run(&repo.root, true, &["fold"]);
        assert_eq!(
            out.status.code(),
            Some(65),
            "fold must refuse the placeholder shape {}",
            shape.slug
        );
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            stderr.contains(&filename),
            "fold refusal should name {}: {stderr}",
            shape.slug
        );
        assert!(
            !repo.root.join("docs/devlog/2020-04.md").exists()
                && !repo.root.join("docs/devlog/2020-05.md").exists(),
            "a refused fold must not write a month file"
        );
    }
}

macro_rules! evidence_shape_tests {
    ($($test:ident => $shape:expr;)*) => {
        $(
            #[test]
            fn $test() {
                run_evidence_shape(&$shape);
            }
        )*
    };
}

evidence_shape_tests! {
    // Refused shapes: no top-level "- " line whose text, after complete
    // same-line comment removal and multi-line comment-block blanking, is
    // non-empty and not a placeholder token (TODO, TBD, n/a, -, >,
    // case-insensitive).
    evidence_shape_refuses_empty_section => EvidenceShape { slug: "2020-05-01-empty-section", why: NEEDED, evidence: "", crlf: false, accept: false, links: true };
    evidence_shape_refuses_dash_space_todo => EvidenceShape { slug: "2020-05-02-dash-space-todo", why: NEEDED, evidence: "- TODO", crlf: false, accept: false, links: true };
    evidence_shape_refuses_ordered_dot_todo => EvidenceShape { slug: "2020-05-03-ordered-dot-todo", why: NEEDED, evidence: "1. TODO", crlf: false, accept: false, links: true };
    evidence_shape_refuses_ordered_paren_todo => EvidenceShape { slug: "2020-05-04-ordered-paren-todo", why: NEEDED, evidence: "2) TODO", crlf: false, accept: false, links: true };
    evidence_shape_refuses_comment_dash_space => EvidenceShape { slug: "2020-05-05-comment-dash-space", why: NEEDED, evidence: "- <!-- recorded nothing -->", crlf: false, accept: false, links: true };
    evidence_shape_refuses_comment_indent_spaces => EvidenceShape { slug: "2020-05-06-comment-indent-spaces", why: NEEDED, evidence: "\x20\x20- <!-- recorded nothing -->", crlf: false, accept: false, links: true };
    evidence_shape_refuses_comment_indent_tab => EvidenceShape { slug: "2020-05-07-comment-indent-tab", why: NEEDED, evidence: "\t- <!-- recorded nothing -->", crlf: false, accept: false, links: true };
    // Generation 4 F1: a tab after the marker, and a bare marker at the end
    // of the section (the document trim turns a trailing "- " into "-").
    evidence_shape_refuses_comment_dash_tab => EvidenceShape { slug: "2020-05-08-comment-dash-tab", why: NEEDED, evidence: "\x20\x20-\t<!-- recorded nothing -->", crlf: false, accept: false, links: true };
    evidence_shape_refuses_star_tab_todo => EvidenceShape { slug: "2020-05-09-star-tab-todo", why: NEEDED, evidence: "*\tTODO", crlf: false, accept: false, links: true };
    evidence_shape_refuses_plus_tab_todo => EvidenceShape { slug: "2020-05-10-plus-tab-todo", why: NEEDED, evidence: "+\tTODO", crlf: false, accept: false, links: true };
    evidence_shape_refuses_bare_dash_trailing_space => EvidenceShape { slug: "2020-05-11-bare-dash-trailing-space", why: NEEDED, evidence: "- ", crlf: false, accept: false, links: true };
    evidence_shape_refuses_bare_dash => EvidenceShape { slug: "2020-05-12-bare-dash", why: NEEDED, evidence: "-", crlf: false, accept: false, links: true };
    // Generation 4 F1 prose: a blockquote marker left after comment removal
    // or around a TODO bullet.
    evidence_shape_refuses_blockquote_comment => EvidenceShape { slug: "2020-05-13-blockquote-comment", why: NEEDED, evidence: "> <!-- recorded nothing -->", crlf: false, accept: false, links: true };
    evidence_shape_refuses_blockquote_todo => EvidenceShape { slug: "2020-05-14-blockquote-todo", why: NEEDED, evidence: "> - TODO", crlf: false, accept: false, links: true };
    evidence_shape_refuses_comment_dash_tab_crlf => EvidenceShape { slug: "2020-05-15-comment-dash-tab-crlf", why: NEEDED, evidence: "\x20\x20-\t<!-- recorded nothing -->", crlf: true, accept: false, links: true };
    // A comment removal that leaves a bare marker (no space was ever there)
    // reads as an empty bullet under the end-of-line rule.
    evidence_shape_refuses_comment_dash_nospace => EvidenceShape { slug: "2020-05-16-comment-dash-nospace", why: NEEDED, evidence: "-<!-- recorded nothing -->", crlf: false, accept: false, links: true };
    // Ordered markers with a tab separator and a bare ordered marker.
    evidence_shape_refuses_ordered_tab_todo => EvidenceShape { slug: "2020-05-17-ordered-tab-todo", why: NEEDED, evidence: "1.\tTODO", crlf: false, accept: false, links: true };
    evidence_shape_refuses_ordered_bare_eof => EvidenceShape { slug: "2020-05-18-ordered-bare-eof", why: NEEDED, evidence: "1.", crlf: false, accept: false, links: true };
    // The strict rule judges only Evidence lines; an unterminated comment
    // under Why is Why prose and cannot hide the Evidence below it.
    evidence_shape_accepts_real_unterminated_comment => EvidenceShape { slug: "2020-05-19-real-unterminated-comment", why: "- Needed. <!-- opened here and never closes", evidence: "- Ran the gate.", crlf: false, accept: true, links: true };
    // Mixed leading whitespace with a space after the marker (round three).
    evidence_shape_refuses_mixed_indent_space_marker => EvidenceShape { slug: "2020-05-20-mixed-indent-space-marker", why: NEEDED, evidence: "\x20\x20\t- <!-- recorded nothing -->", crlf: false, accept: false, links: true };
    // Accepted shapes: real evidence under the grammar.
    evidence_shape_accepts_real_evidence => EvidenceShape { slug: "2020-05-21-real-evidence", why: NEEDED, evidence: "- Ran the gate.", crlf: false, accept: true, links: true };
    evidence_shape_accepts_fenced_opener_under_why => EvidenceShape { slug: "2020-05-22-fenced-opener-under-why", why: "- Needed. The refused shape, quoted as an example:\n\n~~~html\n<!-- recorded nothing\n~~~", evidence: "- Ran the gate.", crlf: false, accept: true, links: true };
    // Generation 4 F4: an inline code span quoting the comment opener is an
    // example, not a live span; the real Evidence below stays visible.
    evidence_shape_accepts_inline_opener_under_why => EvidenceShape { slug: "2020-05-23-inline-opener-under-why", why: "- Needed. The parser recognizes the `<!--` opener.", evidence: "- Ran the gate.", crlf: false, accept: true, links: true };
    evidence_shape_accepts_nested_list_detail => EvidenceShape { slug: "2020-05-24-nested-list-detail", why: NEEDED, evidence: "- Ran the gate.\n\x20\x20- Nested detail with real content.", crlf: false, accept: true, links: true };
    // Under the strict rule only top-level "- " lines count: a fenced block
    // and a blockquoted bullet are not evidence items, so a section holding
    // only them carries no qualifying line.
    evidence_shape_refuses_indented_fence_evidence => EvidenceShape { slug: "2020-05-25-indented-fence-evidence", why: NEEDED, evidence: "\x20\x20```text\ngate output line\n\x20\x20```", crlf: false, accept: false, links: true };
    evidence_shape_refuses_blockquote_real => EvidenceShape { slug: "2020-05-26-blockquote-real", why: NEEDED, evidence: "> - Ran the gate.", crlf: false, accept: false, links: true };
    evidence_shape_refuses_fenced_todo_in_evidence => EvidenceShape { slug: "2020-05-27-fenced-todo-in-evidence", why: NEEDED, evidence: "```text\n- TODO\n```", crlf: false, accept: false, links: true };
    // Links is optional, so Evidence can be the last section; the entry text
    // is right-trimmed when parsed, so a fragment ending in "- " ends in a
    // bare dash. The end-of-line marker rule must catch it.
    evidence_shape_refuses_bare_dash_at_eof => EvidenceShape { slug: "2020-05-28-bare-dash-at-eof", why: NEEDED, evidence: "- ", crlf: false, accept: false, links: false };
    // Generation 5 F1 shapes under the strict rule: a comment removal that
    // leaves exactly a placeholder token (`>`, `-`) reads as a placeholder,
    // while the rule does not recurse into quote or marker prefixes, so a
    // residue that is not exactly a placeholder token still qualifies.
    evidence_shape_refuses_marker_quote_comment => EvidenceShape { slug: "2020-05-29-marker-quote-comment", why: NEEDED, evidence: "- > <!-- hidden -->", crlf: false, accept: false, links: true };
    evidence_shape_accepts_marker_quote_todo => EvidenceShape { slug: "2020-05-30-marker-quote-todo", why: NEEDED, evidence: "- > TODO", crlf: false, accept: true, links: true };
    evidence_shape_refuses_nested_marker_comment => EvidenceShape { slug: "2020-05-31-nested-marker-comment", why: NEEDED, evidence: "- - <!-- hidden -->", crlf: false, accept: false, links: true };
    // The control for the above: a nested bullet with real content still
    // counts as evidence. Rows past May 31 move into April so every slug
    // carries a real calendar date.
    evidence_shape_accepts_nested_real_item => EvidenceShape { slug: "2020-04-21-nested-real-item", why: NEEDED, evidence: "- - Ran the gate.", crlf: false, accept: true, links: true };
    // Generation 5 F4: a fence closed by a longer run, a stray double-backtick
    // run, and ticks inside comments must not break the inline-code matching;
    // A and B stay accepted (the quoted opener is literal), C is refused (both
    // comments are removed and nothing else remains).
    evidence_shape_accepts_fence_closed_by_longer_run => EvidenceShape { slug: "2020-04-22-fence-longer-close", why: "```text\nexample\n````\n\n- Use `<!--`.", evidence: "- Ran tests.", crlf: false, accept: true, links: true };
    evidence_shape_accepts_stray_double_run => EvidenceShape { slug: "2020-04-23-stray-double-run", why: "- Stray `` followed by `<!--`.", evidence: "- Ran tests.", crlf: false, accept: true, links: true };
    evidence_shape_refuses_comment_containing_tick => EvidenceShape { slug: "2020-04-24-comment-with-tick", why: NEEDED, evidence: "- <!-- ` -->\n- <!-- ` -->", crlf: false, accept: false, links: true };
    // Dangling openers: text before an unterminated "<!--" on the same line
    // is visible text and counts; from the opener on, the line is the start
    // of a multi-line comment and does not count.
    evidence_shape_accepts_visible_text_before_dangling_opener => EvidenceShape { slug: "2020-04-25-dangling-visible", why: NEEDED, evidence: "- Visible text before <!-- opens a comment that never closes", crlf: false, accept: true, links: true };
    evidence_shape_refuses_dangling_opener_only => EvidenceShape { slug: "2020-04-26-dangling-only", why: NEEDED, evidence: "- <!-- opens a comment that never closes", crlf: false, accept: false, links: true };
    // Generation 6 F1: a complete multi-line comment block hides its interior
    // lines. The "- " line between "<!--" and "-->" is comment content, not an
    // evidence item, so the section carries no qualifying line and is refused.
    evidence_shape_refuses_comment_block_interior => EvidenceShape { slug: "2020-04-27-comment-block-interior", why: NEEDED, evidence: "<!--\n- Ran the gate.\n-->", crlf: false, accept: false, links: true };
    // The accept side of generation 6 F1: the block hides its interior lines
    // only; a real bullet after the closer is scannable again and qualifies.
    evidence_shape_accepts_real_item_after_comment_block => EvidenceShape { slug: "2020-04-28-hidden-then-real", why: NEEDED, evidence: "<!--\n- Hidden bullet.\n-->\n- Ran the gate.", crlf: false, accept: true, links: true };
    // Generation 8: two complete comment blocks sharing a boundary line. The
    // first block ends mid-line at "-->"; the " <!--" after it opens a second
    // block whose closer is two lines later, so the hidden bullet between
    // them is comment content and the section carries no qualifying line.
    evidence_shape_refuses_shared_boundary_comment_blocks => EvidenceShape { slug: "2020-06-01-shared-boundary-blocks", why: NEEDED, evidence: "<!--\n--> <!--\n- Ran the gate.\n-->", crlf: false, accept: false, links: true };
    evidence_shape_refuses_hidden_boundary_bullet => EvidenceShape { slug: "2020-04-29-hidden-boundary-bullet", why: NEEDED, evidence: "<!--\n- Hidden --> <!--\n-->", crlf: false, accept: false, links: true };
}

#[test]
fn evidence_refusal_names_the_required_format() {
    let repo = Repo::new();
    new(&repo.root, "Real", "2020-04-20", "real");
    success(&repo.root, &["check"]);
    let slug = "2020-05-27-message-format";
    let body = fragment_body(slug, NEEDED, "- TODO", true);
    std::fs::write(
        repo.root
            .join("docs/devlog/pending")
            .join(format!("{slug}.md")),
        body,
    )
    .unwrap();
    let out = run(&repo.root, true, &["--format", "json", "check"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let detail = json["error"]["details"]["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "invalid-fragment")
        .map(|p| p["detail"].as_str().unwrap_or_default())
        .unwrap_or_default()
        .to_string();
    let missing: Vec<&str> = [
        "top-level '- '",
        "TODO, TBD, n/a",
        "record the validation actually run",
    ]
    .into_iter()
    .filter(|phrase| !detail.contains(phrase))
    .collect();
    assert_eq!(
        missing,
        Vec::<&str>::new(),
        "the refusal must name the required format; detail: {detail}"
    );
}

#[test]
fn merge_keeps_one_sided_corrections_and_refuses_incompatible_corrections() {
    let repo = Repo::new();
    new(&repo.root, "Original", "2020-04-20", "original");
    success(&repo.root, &["fold"]);
    let base_text = repo.read("2020-04.md");
    let base = repo.root.join("base");
    let ours = repo.root.join("ours");
    let theirs = repo.root.join("theirs");
    std::fs::write(&base, &base_text).unwrap();
    std::fs::write(&ours, base_text.replace("Shipped.", "Corrected.")).unwrap();
    std::fs::write(&theirs, &base_text).unwrap();
    success(
        &repo.root,
        &[
            "merge",
            base.to_str().unwrap(),
            ours.to_str().unwrap(),
            theirs.to_str().unwrap(),
        ],
    );
    let corrected = std::fs::read_to_string(&ours).unwrap();
    assert!(corrected.contains("Corrected."));
    std::fs::write(&theirs, base_text.replace("Shipped.", "Other correction.")).unwrap();
    let out = run(
        &repo.root,
        true,
        &[
            "merge",
            base.to_str().unwrap(),
            ours.to_str().unwrap(),
            theirs.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(65));
    assert_eq!(std::fs::read_to_string(&ours).unwrap(), corrected);
}
#[test]
fn check_detects_deletion_of_the_entire_pending_directory_and_supports_explicit_base() {
    let repo = Repo::new();
    new(&repo.root, "Immutable", "2020-04-20", "immutable");
    commit(&repo.fixture, &repo.root, "Baseline fragment");
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "change"]);
    std::fs::remove_dir_all(repo.root.join("docs/devlog/pending")).unwrap();
    let out = run(&repo.root, true, &["check", "--base", "main"]);
    assert_eq!(out.status.code(), Some(65));
    assert!(String::from_utf8_lossy(&out.stdout).contains("fragment-deleted"));
}

#[test]
fn default_index_preserves_repository_pending_prose_byte_for_byte() {
    let repo = Repo::new();
    let out = run(
        &repo.root,
        false,
        &["new", "--title", "Month entry", "--date", "2020-04-20"],
    );
    assert!(out.status.success());
    let index = repo.read("README.md").trim_end().to_string()
        + "\n\n## Pending\n\n- Repository planning prose.\n\n## Notes\n\nKeep these notes.\n";
    std::fs::write(repo.root.join("docs/devlog/README.md"), &index).unwrap();
    let out = run(&repo.root, false, &["index"]);
    assert!(out.status.success());
    assert_eq!(repo.read("README.md"), index);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "index already current: 1 months\n"
    );
    let out = run(&repo.root, false, &["check"]);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "docs/devlog: 1 months, 1 entries\nok: no structural problems\n"
    );
    let out = run(&repo.root, false, &["search", "Month entry"]);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "2020-04.md:3:## 2020-04-20 - Month entry\n"
    );
}
#[test]
fn relative_dir_check_enforces_the_default_branch_baseline() {
    let repo = Repo::new();
    new(&repo.root, "Immutable", "2020-04-20", "immutable");
    commit(&repo.fixture, &repo.root, "Baseline fragment");
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "change"]);
    let path = repo
        .root
        .join("docs/devlog/pending/2020-04-20-immutable.md");
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, original.replace("Shipped.", "Edited.")).unwrap();
    let out = run(
        &repo.root,
        true,
        &["--dir", "docs/devlog", "check", "--base", "main"],
    );
    assert_eq!(out.status.code(), Some(65));
    assert!(String::from_utf8_lossy(&out.stdout).contains("fragment-modified"));
}
#[test]
fn git_driver_unions_two_branches_adding_the_first_month_file() {
    let repo = Repo::new();
    std::fs::write(
        repo.root.join(".gitattributes"),
        "docs/devlog/????-??.md merge=devlog\n",
    )
    .unwrap();
    let binary = bin::resolve("devlog").canonicalize().unwrap();
    git(
        &repo.fixture,
        &repo.root,
        &[
            "config",
            "merge.devlog.driver",
            &format!("'{}' merge %O %A %B", binary.display()),
        ],
    );
    commit(&repo.fixture, &repo.root, "Configure driver");
    for branch in ["alpha", "beta"] {
        git(
            &repo.fixture,
            &repo.root,
            &["checkout", "-qb", branch, "main"],
        );
        new(&repo.root, "Same title", "2020-04-20", branch);
        success(&repo.root, &["fold"]);
        commit(&repo.fixture, &repo.root, "First month entry");
    }
    git(&repo.fixture, &repo.root, &["checkout", "-q", "alpha"]);
    git(&repo.fixture, &repo.root, &["merge", "--no-edit", "beta"]);
    let month = repo.read("2020-04.md");
    for slug in ["alpha", "beta"] {
        assert_eq!(
            month
                .matches(&format!("<!-- devlog-id: 2020-04-20-{slug} -->"))
                .count(),
            1
        );
    }
    assert_eq!(month.matches("- Shipped.").count(), 2);
    assert!(month.find("-alpha -->").unwrap() < month.find("-beta -->").unwrap());
    success(&repo.root, &["check"]);
}

#[cfg(unix)]
#[test]
fn failed_fold_index_update_keeps_fragments_for_a_convergent_retry() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    new(&repo.root, "Recoverable", "2020-04-20", "recoverable");
    let index = repo.root.join("docs/devlog/README.md");
    std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o444)).unwrap();
    // A privileged runner can write a read-only file; this permission-based
    // failure scenario exists only when the filesystem enforces its mode.
    if std::fs::OpenOptions::new().write(true).open(&index).is_ok() {
        std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    let out = run(&repo.root, true, &["fold"]);
    std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!out.status.success());
    assert!(
        repo.root
            .join("docs/devlog/pending/2020-04-20-recoverable.md")
            .exists(),
        "failed index update must retain the source fragment"
    );
    success(&repo.root, &["fold"]);
    assert_eq!(
        repo.read("2020-04.md").matches("- Recoverable\n").count(),
        1
    );
    assert!(repo.read("README.md").contains("- [2020-04](2020-04.md)"));
    assert!(
        !repo
            .root
            .join("docs/devlog/pending/2020-04-20-recoverable.md")
            .exists()
    );
    success(&repo.root, &["check"]);
}

fn strict_check(root: &Path, dir: Option<&str>, base: &str) -> Output {
    let mut args = vec!["--format", "json"];
    if let Some(dir) = dir {
        args.extend(["--dir", dir]);
    }
    args.extend(["check", "--base", base, "--fragments-only"]);
    run(root, true, &args)
}

fn assert_problem(out: &Output, kind: &str, path: &str) {
    assert_eq!(
        out.status.code(),
        Some(65),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["schema_version"], "cli.devlog.check.v1");
    assert_eq!(json["ok"], false);
    let matching = json["error"]["details"]["problems"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kind"] == kind && p["path"] == path)
        .count();
    assert_eq!(
        matching, 1,
        "expected exactly one {kind} problem for {path}, got: {json}"
    );
}

#[test]
fn fragments_only_rejects_month_changes_in_all_git_states_and_log_locations() {
    for (dir, explicit) in [
        ("docs/devlog", false),
        ("docs/source/devlog", false),
        ("history/log", true),
    ] {
        for state in ["committed", "staged", "unstaged"] {
            for change in ["added", "modified", "renamed", "deleted"] {
                let repo = Repo::new();
                new(&repo.root, "Baseline", "2020-04-20", "baseline");
                success(&repo.root, &["fold"]);
                if dir != "docs/devlog" {
                    std::fs::create_dir_all(repo.root.join(dir).parent().unwrap()).unwrap();
                    std::fs::rename(repo.root.join("docs/devlog"), repo.root.join(dir)).unwrap();
                }
                commit(&repo.fixture, &repo.root, "Baseline month");
                git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
                let month = repo.root.join(dir).join("2020-04.md");
                let original = std::fs::read_to_string(&month).unwrap();
                match change {
                    "added" => {
                        std::fs::write(
                            repo.root.join(dir).join("2020-03.md"),
                            "# Development log - 2020-03\n",
                        )
                        .unwrap();
                    }
                    "modified" => {
                        std::fs::write(&month, original.replace("Shipped.", "Edited.")).unwrap();
                    }
                    "renamed" => {
                        std::fs::rename(&month, repo.root.join(dir).join("archived.md")).unwrap();
                    }
                    "deleted" => {
                        std::fs::remove_file(&month).unwrap();
                    }
                    _ => unreachable!(),
                }
                match state {
                    "committed" => commit(&repo.fixture, &repo.root, "Change month"),
                    "staged" => {
                        git(&repo.fixture, &repo.root, &["add", "."]);
                    }
                    _ => {}
                }
                let expected = if change == "added" {
                    "2020-03.md"
                } else {
                    "2020-04.md"
                };
                assert_problem(
                    &strict_check(&repo.root, explicit.then_some(dir), "main"),
                    "month-file-changed",
                    &format!("{dir}/{expected}"),
                );
            }
        }
    }
}

#[test]
fn fragments_only_rejects_local_fold_but_trusted_fold_commit_passes_ordinary_check() {
    let repo = Repo::new();
    new(&repo.root, "Merged", "2020-04-20", "merged");
    commit(&repo.fixture, &repo.root, "Merged fragment");
    let baseline =
        String::from_utf8(git(&repo.fixture, &repo.root, &["rev-parse", "HEAD"]).stdout).unwrap();
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
    success(&repo.root, &["fold"]);
    for committed in [false, true] {
        if committed {
            commit(&repo.fixture, &repo.root, "Local fold");
        }
        assert_problem(
            &strict_check(&repo.root, None, "main"),
            "fragment-deleted",
            "docs/devlog/pending/2020-04-20-merged.md",
        );
        assert_problem(
            &strict_check(&repo.root, None, "main"),
            "month-file-changed",
            "docs/devlog/2020-04.md",
        );
        success(&repo.root, &["check", "--base", "main"]);
    }
    git(&repo.fixture, &repo.root, &["checkout", "-q", "main"]);
    success(&repo.root, &["fold"]);
    success(&repo.root, &["check", "--base", baseline.trim()]);
    commit(&repo.fixture, &repo.root, "Scheduled fold");
    success(&repo.root, &["check", "--base", baseline.trim()]);
}

#[test]
fn fragments_only_uses_merge_base_when_main_advances_and_accepts_new_fragments() {
    let repo = Repo::new();
    new(&repo.root, "Merged", "2020-04-20", "merged");
    commit(&repo.fixture, &repo.root, "Merged fragment");
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
    new(&repo.root, "New", "2020-04-21", "new");
    commit(&repo.fixture, &repo.root, "New fragment");
    git(&repo.fixture, &repo.root, &["checkout", "-q", "main"]);
    success(&repo.root, &["fold"]);
    new(&repo.root, "Main only", "2020-04-22", "main-only");
    commit(&repo.fixture, &repo.root, "Main advanced");
    git(&repo.fixture, &repo.root, &["checkout", "-q", "feature"]);
    assert!(strict_check(&repo.root, None, "main").status.success());
    let path = repo.root.join("docs/devlog/pending/2020-04-20-merged.md");
    let old = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, old.replace("Shipped.", "Edited.")).unwrap();
    assert_problem(
        &strict_check(&repo.root, None, "main"),
        "fragment-modified",
        "docs/devlog/pending/2020-04-20-merged.md",
    );
}

#[test]
fn fragments_only_fails_closed_without_a_resolvable_merge_base() {
    let repo = Repo::new();
    for base in ["missing-ref", "main:docs/devlog"] {
        let out = strict_check(&repo.root, None, base);
        assert_eq!(out.status.code(), Some(69));
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["error"]["code"], "baseline-unavailable");
    }
    git(
        &repo.fixture,
        &repo.root,
        &["checkout", "--orphan", "unrelated"],
    );
    commit(&repo.fixture, &repo.root, "Unrelated history");
    assert_eq!(
        strict_check(&repo.root, None, "main").status.code(),
        Some(69)
    );
    assert_eq!(
        run(&repo.root, true, &["check", "--fragments-only"])
            .status
            .code(),
        Some(64)
    );
}

#[test]
fn fragments_only_checks_index_and_head_even_when_worktree_restores_baseline() {
    for committed in [false, true] {
        let repo = Repo::new();
        new(&repo.root, "Baseline", "2020-04-20", "baseline");
        success(&repo.root, &["fold"]);
        commit(&repo.fixture, &repo.root, "Baseline month");
        git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
        let month = repo.root.join("docs/devlog/2020-04.md");
        let original = std::fs::read_to_string(&month).unwrap();
        std::fs::write(&month, original.replace("Shipped.", "Edited.")).unwrap();
        git(&repo.fixture, &repo.root, &["add", "."]);
        if committed {
            commit(&repo.fixture, &repo.root, "Change month");
        }
        std::fs::write(&month, &original).unwrap();
        assert_problem(
            &strict_check(&repo.root, None, "main"),
            "month-file-changed",
            "docs/devlog/2020-04.md",
        );
        assert!(
            run(&repo.root, true, &["check", "--base", "main"])
                .status
                .success()
        );
    }
}

#[test]
fn fragments_only_checks_merged_fragment_changes_hidden_by_a_later_git_layer() {
    for committed in [false, true] {
        let repo = Repo::new();
        new(&repo.root, "Merged", "2020-04-20", "merged");
        commit(&repo.fixture, &repo.root, "Merged fragment");
        git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
        let path = repo.root.join("docs/devlog/pending/2020-04-20-merged.md");
        let original = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, original.replace("Shipped.", "Edited.")).unwrap();
        git(&repo.fixture, &repo.root, &["add", "."]);
        if committed {
            commit(&repo.fixture, &repo.root, "Change fragment");
        }
        std::fs::write(&path, original).unwrap();
        assert_problem(
            &strict_check(&repo.root, None, "main"),
            "fragment-modified",
            "docs/devlog/pending/2020-04-20-merged.md",
        );
    }
}

#[test]
fn fragments_only_passes_new_fragments_without_requiring_the_writer_environment() {
    for state in ["unstaged", "staged", "committed"] {
        let repo = Repo::new();
        git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
        new(&repo.root, "New", "2020-04-20", "new");
        if state != "unstaged" {
            git(&repo.fixture, &repo.root, &["add", "."]);
        }
        if state == "committed" {
            commit(&repo.fixture, &repo.root, "New fragment");
        }
        let out = run(
            &repo.root,
            false,
            &["check", "--base", "main", "--fragments-only"],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let ordinary = run(&repo.root, false, &["check"]);
        assert_eq!(out.stdout, ordinary.stdout);
        assert_eq!(out.stderr, ordinary.stderr);
    }
}

#[test]
fn fragments_only_cannot_hide_baseline_deletions_by_switching_log_conventions() {
    for (old_dir, new_dir) in [
        ("docs/devlog", "docs/source/devlog"),
        ("docs/source/devlog", "docs/devlog"),
    ] {
        let repo = Repo::new();
        new(&repo.root, "Folded", "2020-04-20", "folded");
        success(&repo.root, &["fold"]);
        new(&repo.root, "Merged", "2020-04-21", "merged");
        if old_dir != "docs/devlog" {
            std::fs::create_dir_all(repo.root.join(old_dir).parent().unwrap()).unwrap();
            std::fs::rename(repo.root.join("docs/devlog"), repo.root.join(old_dir)).unwrap();
        }
        commit(&repo.fixture, &repo.root, "Baseline log");
        git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
        std::fs::remove_dir_all(repo.root.join(old_dir)).unwrap();
        std::fs::create_dir_all(repo.root.join(new_dir)).unwrap();
        std::fs::write(repo.root.join(new_dir).join("README.md"), INDEX).unwrap();
        for committed in [false, true] {
            if committed {
                commit(&repo.fixture, &repo.root, "Switch log directory");
            }
            for dir in [None, Some(new_dir)] {
                let out = strict_check(&repo.root, dir, "main");
                assert_problem(&out, "month-file-changed", &format!("{old_dir}/2020-04.md"));
                assert_problem(
                    &out,
                    "fragment-deleted",
                    &format!("{old_dir}/pending/2020-04-21-merged.md"),
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn fragments_only_cannot_hide_custom_log_deletions_by_retargeting_a_symlink() {
    let repo = Repo::new();
    new(&repo.root, "Folded", "2020-04-20", "folded");
    success(&repo.root, &["fold"]);
    new(&repo.root, "Merged", "2020-04-21", "merged");
    std::fs::create_dir_all(repo.root.join("history")).unwrap();
    std::fs::rename(repo.root.join("docs/devlog"), repo.root.join("history/log")).unwrap();
    commit(&repo.fixture, &repo.root, "Baseline custom log");
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
    std::fs::remove_dir_all(repo.root.join("history/log")).unwrap();
    std::fs::create_dir_all(repo.root.join("history/other")).unwrap();
    std::fs::write(repo.root.join("history/other/README.md"), INDEX).unwrap();
    std::os::unix::fs::symlink("other", repo.root.join("history/log")).unwrap();
    for committed in [false, true] {
        if committed {
            commit(&repo.fixture, &repo.root, "Retarget custom log");
        }
        let out = strict_check(&repo.root, Some("history/log"), "main");
        assert_problem(&out, "month-file-changed", "history/log/2020-04.md");
        assert_problem(
            &out,
            "fragment-deleted",
            "history/log/pending/2020-04-21-merged.md",
        );
    }
}

#[cfg(unix)]
fn baseline_symlink_retarget(committed: bool, ancestor: bool) {
    let repo = Repo::new();
    new(&repo.root, "Folded", "2020-04-20", "folded");
    success(&repo.root, &["fold"]);
    new(&repo.root, "Merged", "2020-04-21", "merged");
    let (old_dir, new_dir, link, selected) = if ancestor {
        (
            "history/old/log",
            "history/new/log",
            "history/link",
            "history/link/log",
        )
    } else {
        ("history/old", "history/new", "history/log", "history/log")
    };
    std::fs::create_dir_all(repo.root.join(old_dir).parent().unwrap()).unwrap();
    std::fs::rename(repo.root.join("docs/devlog"), repo.root.join(old_dir)).unwrap();
    std::os::unix::fs::symlink("old", repo.root.join(link)).unwrap();
    commit(&repo.fixture, &repo.root, "Baseline symlink log");
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
    // The original symlink and its target are supported while unchanged.
    assert!(
        strict_check(&repo.root, Some(selected), "main")
            .status
            .success()
    );
    std::fs::remove_dir_all(repo.root.join("history/old")).unwrap();
    std::fs::create_dir_all(repo.root.join(new_dir)).unwrap();
    std::fs::write(repo.root.join(new_dir).join("README.md"), INDEX).unwrap();
    std::fs::remove_file(repo.root.join(link)).unwrap();
    std::os::unix::fs::symlink("new", repo.root.join(link)).unwrap();
    if committed {
        commit(&repo.fixture, &repo.root, "Retarget baseline log symlink");
    }
    let out = strict_check(&repo.root, Some(selected), "main");
    assert_problem(&out, "log-path-changed", link);
    let ordinary = run(&repo.root, false, &["--dir", selected, "check"]);
    assert!(ordinary.status.success());
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_unstaged_baseline_symlink_retarget() {
    baseline_symlink_retarget(false, false);
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_committed_baseline_symlink_retarget() {
    baseline_symlink_retarget(true, false);
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_unstaged_baseline_symlink_ancestor_retarget() {
    baseline_symlink_retarget(false, true);
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_committed_baseline_symlink_ancestor_retarget() {
    baseline_symlink_retarget(true, true);
}

#[cfg(unix)]
fn baseline_symlink_intermediate_retarget(committed: bool, selected: &str) {
    let repo = Repo::new();
    new(&repo.root, "Folded", "2020-04-20", "folded");
    success(&repo.root, &["fold"]);
    new(&repo.root, "Merged", "2020-04-21", "merged");
    std::fs::create_dir_all(repo.root.join("history/nested/deeper")).unwrap();
    std::fs::write(repo.root.join("history/nested/deeper/.keep"), "").unwrap();
    std::fs::rename(
        repo.root.join("docs/devlog"),
        repo.root.join("history/nested/old"),
    )
    .unwrap();
    std::os::unix::fs::symlink("nested/deeper", repo.root.join("history/pivot")).unwrap();
    std::os::unix::fs::symlink("pivot/../old", repo.root.join("history/log")).unwrap();
    commit(
        &repo.fixture,
        &repo.root,
        "Baseline intermediate symlink log",
    );
    git(&repo.fixture, &repo.root, &["checkout", "-qb", "feature"]);
    assert!(
        strict_check(&repo.root, Some(selected), "main")
            .status
            .success()
    );
    std::fs::remove_dir_all(repo.root.join("history/nested/old")).unwrap();
    std::fs::create_dir_all(repo.root.join("history/new/deeper")).unwrap();
    std::fs::write(repo.root.join("history/new/deeper/.keep"), "").unwrap();
    std::fs::create_dir_all(repo.root.join("history/new/old")).unwrap();
    std::fs::write(repo.root.join("history/new/old/README.md"), INDEX).unwrap();
    std::fs::remove_file(repo.root.join("history/pivot")).unwrap();
    std::os::unix::fs::symlink("new/deeper", repo.root.join("history/pivot")).unwrap();
    if committed {
        commit(
            &repo.fixture,
            &repo.root,
            "Retarget intermediate log symlink",
        );
    }
    let out = strict_check(&repo.root, Some(selected), "main");
    assert_problem(&out, "log-path-changed", "history/pivot");
    assert_problem(&out, "month-file-changed", "history/nested/old/2020-04.md");
    assert_problem(
        &out,
        "fragment-deleted",
        "history/nested/old/pending/2020-04-21-merged.md",
    );
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_unstaged_baseline_symlink_intermediate_retarget() {
    baseline_symlink_intermediate_retarget(false, "history/log");
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_committed_baseline_symlink_intermediate_retarget() {
    baseline_symlink_intermediate_retarget(true, "history/log");
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_unstaged_baseline_symlink_in_parent_traversal_arg() {
    baseline_symlink_intermediate_retarget(false, "history/pivot/../old");
}

#[cfg(unix)]
#[test]
fn fragments_only_rejects_committed_baseline_symlink_in_parent_traversal_arg() {
    baseline_symlink_intermediate_retarget(true, "history/pivot/../old");
}
