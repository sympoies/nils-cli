## 2026-11-29 - Document the Bash prerequisite for local validation
<!-- devlog-id: 2026-11-29-bash-prereq-docs-4191 -->

### Result

- AGENTS.md, DEVELOPMENT.md, and BINARY_DEPENDENCIES.md now state that every
  nils-cli-checks-entrypoint.sh invocation requires Bash 4.4 or newer, with an
  explicit way to invoke a suitable interpreter when the PATH bash is older.
- The distinct fixed /bin/bash requirement for agent-hook finish-line stays
  unchanged.

### Why / context

- PR #4165 made the entrypoint reject older Bash up front, but the local
  validation command docs did not state that prerequisite, and
  BINARY_DEPENDENCIES.md described the CI-helper Bash as typically preinstalled
  even though macOS ships Bash 3.2.

### Evidence

- Wording verified against scripts/ci/nils-cli-checks-entrypoint.sh on the
  current main; the docs-only checks lane passed on this head.

### Links

- <https://github.com/sympoies/nils-cli/issues/4191>
