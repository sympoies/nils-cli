## 2026-12-07 - forge-cli repo archive, unarchive and delete lifecycle commands
<!-- devlog-id: 2026-12-07-forge-repo-lifecycle -->

### Result

- Added `repo archive`, `repo unarchive` and `repo delete` to the forge-cli
  repo subtree through the existing provider/identity layer for GitHub and
  GitLab; delete requires an exact `--confirm` match, refuses non-archived
  repositories without `--allow-unarchived`, previews what would be lost with
  `--dry-run`, reads state back after every write (404 gone / scheduled
  deletion), and never prompts interactively.
- 10 integration tests pass (4 Tier-A delete safeguards plus 6 Tier-B happy
  paths, noops, dry-run and delayed deletion), all driven by stub gh/glab
  backends only; no live provider calls.

### Why / context

- Issue #4497: repository lifecycle management previously required the browser
  or per-provider CLIs; deletion is irreversible, so confirm guards, the
  non-archived refusal and read-back are the safety mechanism.

### Evidence

- cargo test -p nils-forge-cli --test repo_lifecycle: 10 passed; zsh/bash
  completions regenerated with syntax checks; file-size baseline updated for
  the cli.rs row only; markdownlint audit passes.

### Links

- Refs #4497
