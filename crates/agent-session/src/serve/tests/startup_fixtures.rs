//! Stateful tmux fixtures for create tests; resume-only callers retain their existing probe.
use super::{Path, PathBuf, executable, live_pane_stub_prelude};

/// The `new-session` provider-transport consume snippet shared by tmux
/// fixtures: reads and unlinks the private provider-environment transport
/// named by `AGENT_SESSION_PRIVATE_PROVIDER_ENV`, the way the held launch
/// wrapper (`startup/held-launch.sh`) does before the provider starts. A
/// fixture launch completes the consume handshake whether or not the ambient
/// environment carries provider keys (sympoies/nils-cli#4630).
pub(in crate::serve) const PROVIDER_ENV_CONSUME: &str = "transport=''; for arg in \"$@\"; do case \"$arg\" in AGENT_SESSION_PRIVATE_PROVIDER_ENV=*) transport=\"${arg#AGENT_SESSION_PRIVATE_PROVIDER_ENV=}\" ;; esac; done; if [ -n \"$transport\" ] && [ -f \"$transport\" ]; then cat \"$transport\" > /dev/null; rm -f \"$transport\"; fi;";

pub(super) const RESUME_READY: &str = include_str!("../../../tests/fixtures/resume-ready.sh");

pub(super) fn resume_tmux(dir: &Path, log: &Path) -> PathBuf {
    fixture_tmux(
        dir,
        log,
        r#"[ "$resume_live" = true ] && exit 0; printf '%s\n' "can't find session: fixture" >&2; exit 1"#,
    )
}

pub(in crate::serve) fn live_resume_tmux(dir: &Path, log: &Path) -> PathBuf {
    fixture_tmux(
        dir,
        log,
        r#"if [ -s "$NILS_TEST_PANE_PARENT/.pane-identity" ]; then set -- $(cat "$NILS_TEST_PANE_PARENT/.pane-identity"); kill -0 "$1" 2>/dev/null && exit 0; fi; printf '%s\n' "can't find session: fixture" >&2; exit 1"#,
    )
}

/// A tmux fixture whose `new-session` also reads and unlinks the private
/// provider-environment transport named by `AGENT_SESSION_PRIVATE_PROVIDER_ENV`,
/// like the held launch wrapper, so a launch completes the consume handshake
/// whether or not the ambient environment carries provider keys.
fn fixture_tmux(dir: &Path, log: &Path, probe: &str) -> PathBuf {
    let pane_stub = live_pane_stub_prelude(dir);
    executable(
        &dir.join("tmux"),
        &format!(
            "#!/usr/bin/env sh\n{pane_stub}\npane_dead=0\nprintf '%s\\n' \"$*\" >> {}\n{RESUME_READY}\ncase \"$1\" in\n  has-session) {probe} ;;\n  new-session) {PROVIDER_ENV_CONSUME} heartbeat=''; slot=0; for arg in \"$@\"; do if [ \"$slot\" = 2 ]; then incarnation=\"$arg\"; break; elif [ \"$slot\" = 1 ]; then slot=2; else case \"$arg\" in */coordination/heartbeat) heartbeat=\"$arg\"; slot=1 ;; esac; fi; done; if [ -n \"$heartbeat\" ] && [ -n \"$incarnation\" ]; then mkdir -p \"$(dirname \"$heartbeat\")\"; printf '%s:%s\\n' \"$incarnation\" \"$(date +%s)\" > \"$heartbeat\"; chmod 600 \"$heartbeat\"; fi; start_live_pane || exit 1; printf '%s\\t%s\\t%s\\n' '$77' '%77' \"$NILS_TEST_PANE_PID\"; exit 0 ;;\n  display-message) dead=''; case \"$5\" in *pane_dead*) dead=\" $pane_dead\" ;; esac; set -- $(cat \"$NILS_TEST_PANE_PARENT/.pane-identity\"); printf '%s\\t%s\\t%s%s\\n' '$77' '%77' \"$1\" \"$dead\"; exit 0 ;;\n  *) exit 0 ;;\nesac\n",
            shell_words::quote(&log.to_string_lossy())
        ),
    )
}
