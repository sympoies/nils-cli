## 2026-12-11 - claude-cli seeds hasSeenAutoDefaultNotice for new account dirs
<!-- devlog-id: 2026-12-11-issue-4290-seed-auto-default-notice -->

### Result

- The account-dir publication seed map now writes hasSeenAutoDefaultNotice:
  true next to hasCompletedOnboarding in a fresh .claude.json, so a new account
  dir starts without Claude Code 2.1.330's auto-mode-default dialog. The seed
  applies only when the config file is absent; existing dirs are never
  rewritten.

### Why / context

- The dialog condition (hasCompletedOnboarding true without
  hasSeenAutoDefaultNotice, once per config dir) was read from the installed
  Claude Code 2.1.330 binary, not public docs; a non-interactive first prompt
  is lost at the modal. The exact condition also depends on feature gates that
  cannot be read from outside, so the issue asks for confirmation with a fresh,
  logged-in directory after release.

### Evidence

- Test-first red to green on
  auth_remote_pull_all_projects_every_profile_into_its_own_config_dir, recorded
  via test-first-evidence; cargo test -p nils-claude-cli: 295 passed; bash
  scripts/ci/nils-cli-checks-entrypoint.sh --local-fast: pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/4290>
