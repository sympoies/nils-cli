use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use nils_test_support::cmd::CmdOutput;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::common::MacosAgentHarness;

/// Saves like Peekaboo 4.11.1: to `--path` when given, otherwise to the Desktop,
/// while the JSON result reports null paths.
const FAKE_PEEKABOO: &str = r#"#!/bin/sh
case " $* " in *" see "*) ;; *) echo '{"success":true}'; exit 0 ;; esac
out="$HOME/Desktop/capture.png"
while [ $# -gt 0 ]; do
  [ "$1" = "--path" ] && out="$2"
  shift
done
printf 'fixture-png' > "$out"
echo '{"success":true,"data":{"path":null,"screenshot_raw":null}}'
"#;

const FAKE_SSH: &str = r#"#!/bin/sh
while [ "$1" = "-o" ]; do shift 2; done
[ "$1" = "--" ] && shift
shift 2
exec "$NILS_MACOS_AGENT_REMOTE_BIN" "$@"
"#;

struct Fixture {
    harness: MacosAgentHarness,
    cwd: TempDir,
    desktop: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let harness = MacosAgentHarness::new();
        let cwd = TempDir::new().expect("cwd");
        let desktop = harness.home_dir().join("Desktop");
        fs::create_dir(&desktop).expect("desktop");
        write_executable(&cwd.path().join("peekaboo"), FAKE_PEEKABOO);
        write_executable(&cwd.path().join("ssh"), FAKE_SSH);
        Self {
            harness,
            cwd,
            desktop,
        }
    }

    fn exec(&self, ssh: bool, argv: &[&str]) -> CmdOutput {
        let root = self.cwd.path();
        let path = |name: &str| root.join(name).to_str().expect("utf-8 path").to_owned();
        let agent = self.harness.macos_agent_bin();
        let options = self
            .harness
            .cmd_options(root)
            .with_env("NILS_MACOS_AGENT_PEEKABOO_BIN", &path("peekaboo"))
            .with_env("NILS_MACOS_AGENT_SSH_BIN", &path("ssh"))
            .with_env(
                "NILS_MACOS_AGENT_REMOTE_BIN",
                agent.to_str().expect("agent path"),
            )
            .with_env("NILS_MACOS_AGENT_REMOTE_ROOT", &path("remote-sessions"));
        let journal = TempDir::new_in(root).expect("journal root");
        let out_dir = journal.path().join("run");
        let mut args = vec!["--format", "json", "--error-format", "json", "exec"];
        if ssh {
            args.extend(["--host", "fixture-role"]);
        }
        args.extend(["--out-dir", out_dir.to_str().expect("out dir"), "--"]);
        args.extend(argv);
        self.harness.run_with_options(root, &args, options)
    }

    fn desktop_files(&self) -> usize {
        fs::read_dir(&self.desktop).expect("desktop").count()
    }
}

#[test]
fn see_without_an_output_path_is_refused_before_it_can_write_to_the_desktop() {
    let fixture = Fixture::new();
    for ssh in [false, true] {
        for argv in [
            &["see", "--window-id", "101", "--no-elements", "--json"][..],
            &["see", "--app", "Calculator", "--no-elements", "--json"],
            &["see", "--app", "Calculator", "--mode", "multi", "--json"],
            &["see", "--app", "Calculator"],
        ] {
            let out = fixture.exec(ssh, argv);
            assert_eq!(fixture.desktop_files(), 0, "ssh={ssh} {argv:?}");
            assert_eq!(out.code, 78, "ssh={ssh} {argv:?}: {}", out.stderr_text());
            let error = &out.stderr_json()["error"];
            assert_eq!(error["class"], "policy");
            assert!(
                error["hints"][0]
                    .as_str()
                    .is_some_and(|hint| hint.contains("--path")),
                "ssh={ssh} {argv:?}: {error}"
            );
        }
    }
}

#[test]
fn see_with_an_explicit_output_path_writes_only_that_file() {
    let fixture = Fixture::new();
    for ssh in [false, true] {
        for target in [["--window-id", "101"], ["--app", "Calculator"]] {
            let png = fixture.cwd.path().join("private.png");
            let png_arg = png.to_str().expect("png path");
            let mut argv = vec!["see"];
            argv.extend(target);
            argv.extend(["--no-elements", "--path", png_arg, "--json"]);
            let out = fixture.exec(ssh, &argv);
            assert_eq!(out.code, 0, "ssh={ssh} {argv:?}: {}", out.stderr_text());
            assert_eq!(fs::read(&png).expect("explicit capture"), b"fixture-png");
            assert_eq!(fixture.desktop_files(), 0, "ssh={ssh} {argv:?}");
            fs::remove_file(&png).expect("reset capture");
        }
    }
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write executable");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod executable");
}
