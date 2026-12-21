//! Record working-session input while modeling Claude identity and paste state.
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(in crate::serve::tests) fn tmux(dir: &Path) -> (PathBuf, PathBuf) {
    let (bin, journal) = super::super::recording_tmux(dir);
    let script = fs::read_to_string(&bin).unwrap().replacen(
        "capture-pane) printf 'pane\\n'; exit 0 ;;",
        r#"capture-pane) printf '────────────────────\n❯ \n────────────────────\n'; exit 0 ;;
  show-environment)
    while [ "$#" -ge 4 ] && [ "$1" = show-environment ] && [ "$2" = -t ]; do
      id=${3#hs-claude-}
      case "$4" in
        AGENT_SESSION_ID) printf 'AGENT_SESSION_ID=%s\n' "$id" ;;
        AGENT_SESSION_STATE_DIR) printf 'AGENT_SESSION_STATE_DIR=%s\n' "$NILS_TEST_PANE_PARENT" ;;
        AGENT_SESSION_RUNTIME_ID) printf 'AGENT_SESSION_RUNTIME_ID=launch-%s\n' "$id" ;;
        *) exit 1 ;;
      esac
      shift 4
      [ "$#" -eq 0 ] && break
      [ "$1" = ';' ] || exit 1
      shift
    done
    [ "$#" -eq 0 ] || exit 1 ;;"#,
        1,
    );
    fs::write(&bin, script).unwrap();
    (super::model_claude_paste(bin), journal)
}
