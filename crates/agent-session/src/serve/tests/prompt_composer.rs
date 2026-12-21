//! Composer observations for delivery fixtures.
use super::*;

#[path = "prompt_composer/image_path_lines.rs"]
mod image_path_lines;
#[path = "prompt_composer/permission.rs"]
mod permission;
#[path = "prompt_composer/post_paste.rs"]
mod post_paste;
#[path = "prompt_composer/recording.rs"]
pub(super) mod recording;
#[path = "prompt_composer/unknown_approval.rs"]
mod unknown_approval;

pub(super) fn empty_composer_tmux(dir: &Path) -> PathBuf {
    let bin = minimal_tmux(dir);
    let script = fs::read_to_string(&bin).unwrap().replace(
        "capture-pane) printf 'pane\\n'; exit 0 ;;",
        "capture-pane) printf '────────────────────\\n❯ \\n────────────────────\\n› \\n'; exit 0 ;;",
    );
    fs::write(&bin, script).unwrap();
    bin
}

/// `empty_composer_tmux` that also marks the first Enter in the returned file,
/// so a fixture can act once the prompt has been submitted.
pub(super) fn empty_composer_tmux_marking_enter(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = empty_composer_tmux(dir);
    let entered = dir.join("entered");
    let script = fs::read_to_string(&bin).unwrap().replace(
        "  capture-pane)",
        &format!(
            "  send-keys) case \"$*\" in *Enter*) touch '{}' ;; esac; exit 0 ;;\n  capture-pane)",
            entered.display()
        ),
    );
    fs::write(&bin, script).unwrap();
    (bin, entered)
}

/// Show an empty composer before Enter and the provider's queued pane after it.
pub(super) fn minimal_tmux_showing(dir: &Path, pane: &str) -> PathBuf {
    let bin = minimal_tmux(dir);
    let shown = dir.join("shown-pane");
    let entered = dir.join("entered");
    fs::write(&shown, pane).unwrap();
    let script = fs::read_to_string(&bin).unwrap().replace(
        "capture-pane) printf 'pane\\n'; exit 0 ;;",
        &format!("capture-pane) if [ -f '{entered}' ]; then cat '{shown}'; else printf '────────────────────\\n❯ \\n────────────────────\\n'; fi; exit 0 ;;\n  send-keys) touch '{entered}'; exit 0 ;;",
            entered=entered.display(), shown=shown.display()),
    );
    fs::write(&bin, script).unwrap();
    bin
}

/// Give an existing acknowledgement fixture a real pre-Enter composer.
pub(super) fn model_claude_paste(tmux: PathBuf) -> PathBuf {
    let script = fs::read_to_string(&tmux).unwrap().replacen(
        "#!/usr/bin/env sh\n",
        r#"#!/usr/bin/env sh
unset TMUX TMUX_TMPDIR
root=${0%/*}
socket="$root/fixture.sock"
if [ "$1" != -S ]; then
  exec "$0" -S "$socket" "$@"
fi
[ "$2" = "$socket" ] || exit 64
shift 2
case "$1" in
  load-buffer)
    for file do :; done
    cat "$file" > "$root/claude-model-buffer" ;;
  paste-buffer)
    cat "$root/claude-model-buffer" > "$root/claude-model-composer" ;;
  send-keys)
    for key do :; done
    if [ "$key" = Enter ]; then : > "$root/claude-model-composer"; fi ;;
  capture-pane)
    if [ -s "$root/claude-model-composer" ]; then
      printf '────────────────────\n❯ %s\n────────────────────\n' "$(cat "$root/claude-model-composer")"
      exit 0
    fi ;;
esac
"#,
        1,
    );
    fs::write(&tmux, script).unwrap();
    tmux
}
