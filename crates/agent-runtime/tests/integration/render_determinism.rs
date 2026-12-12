//! Cross-process determinism gate. Spawns the `agent-runtime` binary
//! twice against `tests/fixtures/render-determinism/`, deleting
//! `.render-cache.json` between runs so the second invocation is a
//! cache-miss rather than a cache-hit. A byte-level walk over both
//! `build/<product>/` trees must compare equal — if it ever diverges,
//! something inside the render pipeline started depending on
//! per-process state (HashMap iteration order, wall-clock time, env).
//!
//! Negative-control reminder: injecting a `SystemTime::now()`-derived
//! value into any helper or writer path makes this test diverge on
//! the second run. The crate-wide `clippy::disallowed_methods` gate
//! is the first line of defense; this test is the byte-level proof
//! that the gate's intent holds end-to-end.

use nils_test_support::bin;
use nils_test_support::cmd::{self, CmdOutput};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn agent_runtime_bin() -> PathBuf {
    bin::resolve("agent-runtime")
}

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/render-determinism")
}

/// Copy the read-only on-disk fixture into a tempdir so each test run
/// gets a private working tree (render writes `build/` next to the
/// manifests).
fn copy_fixture_to_tempdir() -> TempDir {
    let tmp = TempDir::new().unwrap();
    copy_tree(&fixture_root(), tmp.path());
    tmp
}

fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_tree(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).unwrap();
        }
    }
}

fn run(args: &[&str]) -> CmdOutput {
    cmd::run(&agent_runtime_bin(), args, &[], None)
}

fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            walk(base, &path, out);
            continue;
        }
        // `.render-cache.json` is included in the comparison. The cache
        // is BTreeMap-backed (see `render::cache`) and its on-disk form
        // is documented as byte-stable, so two cold processes must emit
        // byte-equal cache files when the source tree is unchanged.
        let bytes = fs::read(&path).unwrap();
        let rel = path
            .strip_prefix(base)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        out.insert(rel, bytes);
    }
}

fn assert_cross_process_byte_equal(product: &str) {
    let tmp = copy_fixture_to_tempdir();
    let root_str = tmp.path().to_str().unwrap();

    // First run — populates `build/<product>/` and `.render-cache.json`.
    let first = run(&["render", "--source-root", root_str, "--product", product]);
    assert_eq!(first.code, 0, "first render exit: {}", first.stderr_text());

    let build_dir = tmp.path().join("build").join(product);
    let cache_path = build_dir.join(".render-cache.json");
    assert!(
        cache_path.exists(),
        "cache file should exist after first run"
    );
    let snapshot_first = snapshot(&build_dir);

    // Force a cache-miss path on the second run by deleting the cache.
    fs::remove_file(&cache_path).unwrap();
    let second = run(&["render", "--source-root", root_str, "--product", product]);
    assert_eq!(
        second.code,
        0,
        "second render exit: {}",
        second.stderr_text()
    );
    let snapshot_second = snapshot(&build_dir);
    assert_eq!(
        snapshot_second, snapshot_first,
        "cross-process render for product={product} was not byte-identical",
    );
}

fn assert_support_matrix_cross_process_byte_equal() {
    let tmp = copy_fixture_to_tempdir();
    let root_str = tmp.path().to_str().unwrap();

    let first = run(&[
        "render",
        "--source-root",
        root_str,
        "--target",
        "support-matrix",
    ]);
    assert_eq!(first.code, 0, "first render exit: {}", first.stderr_text());
    let build_dir = tmp.path().join("build/shared");
    let snapshot_first = snapshot(&build_dir);

    fs::remove_dir_all(&build_dir).unwrap();
    let second = run(&[
        "render",
        "--source-root",
        root_str,
        "--target",
        "support-matrix",
    ]);
    assert_eq!(
        second.code,
        0,
        "second render exit: {}",
        second.stderr_text()
    );
    let snapshot_second = snapshot(&build_dir);
    assert_eq!(
        snapshot_second, snapshot_first,
        "support-matrix render was not byte-identical",
    );
}

#[test]
fn cross_process_render_is_byte_identical_for_codex() {
    assert_cross_process_byte_equal("codex");
}

#[test]
fn cross_process_render_is_byte_identical_for_claude() {
    assert_cross_process_byte_equal("claude");
}

#[test]
fn cross_process_support_matrix_render_is_byte_identical() {
    assert_support_matrix_cross_process_byte_equal();
}

mod declared_products {
    use super::*;
    use pretty_assertions::assert_eq;

    fn omit(root: &Path, name: &str) {
        let path = root.join(format!("manifests/{name}.yaml"));
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            path,
            text.split_once("hermes:").unwrap().0.trim_end().to_owned() + "\n",
        )
        .unwrap();
    }

    fn pair() -> TempDir {
        let tmp = copy_fixture_to_tempdir();
        for name in ["product-capabilities", "runtime-roots", "surfaces"] {
            omit(tmp.path(), name);
        }
        tmp
    }

    #[test]
    fn render_matrix_and_audit() {
        for (tmp, products) in [
            (pair(), &["codex", "claude"][..]),
            (
                copy_fixture_to_tempdir(),
                &["codex", "claude", "hermes"][..],
            ),
        ] {
            let root = tmp.path().to_str().unwrap();
            for product in products {
                let out = run(&["render", "--source-root", root, "--product", product]);
                assert_eq!(out.code, 0, "{}", out.stderr_text());
            }
            let matrix = run(&[
                "render",
                "--source-root",
                root,
                "--target",
                "support-matrix",
            ]);
            assert_eq!(matrix.code, 0, "{}", matrix.stderr_text());
            assert!(
                matrix
                    .stderr_text()
                    .contains(&format!("rows={}", products.len()))
            );
            let md = fs::read_to_string(tmp.path().join("build/shared/SUPPORT_MATRIX.md")).unwrap();
            assert_eq!(md.to_lowercase().contains("hermes"), products.len() == 3);
            if products.len() == 2 {
                let stale = tmp.path().join("build/hermes");
                assert!(!stale.exists());
                fs::create_dir_all(&stale).unwrap();
                fs::write(stale.join("old.md"), "$AGENT_HOME").unwrap();
            }
            let out = run(&["audit-drift", "--source-root", root]);
            assert_eq!(out.code, 0, "{} {}", out.stdout_text(), out.stderr_text());
        }
    }

    #[test]
    fn paired_declarations() {
        for name in ["product-capabilities", "runtime-roots"] {
            let tmp = copy_fixture_to_tempdir();
            omit(tmp.path(), name);
            let out = run(&["render", "--source-root", tmp.path().to_str().unwrap()]);
            assert_eq!(out.code, 2);
            assert!(
                out.stderr_text().contains(name) && out.stderr_text().contains("hermes"),
                "{}",
                out.stderr_text()
            );
            assert!(!tmp.path().join("build").exists());
            let audit = run(&["audit-drift", "--source-root", tmp.path().to_str().unwrap()]);
            assert_eq!(audit.code, 1);
            assert!(
                format!("{}{}", audit.stdout_text(), audit.stderr_text())
                    .contains("source-manifest")
            );
        }
    }

    #[test]
    fn invalid_roots_and_surface_membership() {
        for (key, replacement, expected) in [
            ("codex", "", "codex"),
            ("claude", "", "claude"),
            ("codex", "codez", "codez"),
        ] {
            let tmp = pair();
            let path = tmp.path().join("manifests/runtime-roots.yaml");
            let mut text = fs::read_to_string(&path).unwrap();
            let start = text.find(&format!("  {key}:")).unwrap();
            if replacement.is_empty() {
                let end = text
                    .find("  claude:")
                    .filter(|&i| i > start)
                    .unwrap_or(text.len());
                text.replace_range(start..end, "");
            } else {
                text = text.replacen(key, replacement, 1);
            }
            fs::write(path, text).unwrap();
            let out = run(&["render", "--source-root", tmp.path().to_str().unwrap()]);
            assert_eq!(out.code, 2);
            assert!(
                out.stderr_text().contains("runtime-roots.yaml")
                    && out.stderr_text().contains(expected),
                "{}",
                out.stderr_text()
            );
        }
        let tmp = copy_fixture_to_tempdir();
        omit(tmp.path(), "surfaces");
        let out = run(&[
            "render",
            "--source-root",
            tmp.path().to_str().unwrap(),
            "--target",
            "support-matrix",
        ]);
        assert_eq!(out.code, 2);
        assert!(out.stderr_text().contains("hermes"));
        assert!(!tmp.path().join("build").exists());
    }

    #[test]
    fn prompt_only() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("AGENT_HOME.md"),
            r#"{% if product == "agy" %}AGY{% else %}other{% endif %}"#,
        )
        .unwrap();
        for _ in 0..2 {
            let out = run(&[
                "render",
                "--source-root",
                tmp.path().to_str().unwrap(),
                "--target",
                "home-prompt",
                "--product",
                "agy",
                "--update-golden",
            ]);
            assert_eq!(out.code, 0, "{}", out.stderr_text());
            for dir in ["build", "tests/golden"] {
                assert_eq!(
                    fs::read_to_string(tmp.path().join(dir).join("agy/AGENT_HOME.md")).unwrap(),
                    "AGY"
                );
            }
        }
    }

    #[test]
    fn unavailable_products_cannot_use_stray_targets() {
        let tmp = pair();
        let root = tmp.path().to_str().unwrap();
        for product in ["agy", "hermes"] {
            let target = tmp.path().join("targets").join(product);
            fs::create_dir_all(&target).unwrap();
            fs::write(
                target.join("link-map.yaml"),
                "schema_version: 1
entries:
  - id: sample
    kind: symlinked-file
    source: manifests/skills.yaml
    destination: skills/sample/SKILL.md
",
            )
            .unwrap();
            let stale = tmp.path().join("live/skills/old/SKILL.md");
            fs::create_dir_all(stale.parent().unwrap()).unwrap();
            if !stale.exists() {
                std::os::unix::fs::symlink(tmp.path().join("manifests/skills.yaml"), &stale)
                    .unwrap();
            }
            let before = snapshot(tmp.path());
            let home = format!("{root}/live");
            let state = format!("{root}/state");
            for op in ["install", "prune-stale", "list-skills", "doctor", "render"] {
                let mut args = vec![op, "--source-root", root, "--product", product];
                if matches!(op, "install" | "prune-stale") {
                    args.extend(["--apply", "--no-overlay", "--live-home", &home]);
                }
                if op == "install" {
                    args.extend(["--state-home", &state]);
                }
                let out = run(&args);
                assert_eq!(out.code, 2, "{op} {product}: {}", out.stderr_text());
                assert!(out.stderr_text().contains(product), "{}", out.stderr_text());
                assert_eq!(snapshot(tmp.path()), before);
                assert!(stale.is_symlink());
                assert!(!tmp.path().join("state").exists());
            }
        }
    }
}
