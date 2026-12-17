# nils-cli

[![CI](https://github.com/sympoies/nils-cli/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/sympoies/nils-cli/actions/workflows/ci.yml)
[![Coverage](https://raw.githubusercontent.com/sympoies/nils-cli/coverage-badge/badges/coverage.svg)](https://github.com/sympoies/nils-cli/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/sympoies/nils-cli?sort=semver)](https://github.com/sympoies/nils-cli/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

A Rust workspace of focused CLI binaries for API testing, Git operations, agent workflow evidence, provider automation, planning, and
desktop/media utilities. Shared crates keep JSON contracts, terminal UX, and cross-CLI behavior consistent.

## Automation-first contract

Interactive human use remains supported, while agents and system automation are
first-class consumers. Automation-facing commands publish versioned JSON
envelopes, stable machine error codes, deterministic exit status, and bounded,
privacy-safe diagnostics. Recoverable failures expose retryability and the next
action structurally; callers never parse prose to choose recovery behavior.

## CLI surface map

Start here when choosing a binary. The source of truth for the current installable binary list is:

```bash
bash scripts/workspace-bins.sh
```

Completion obligations for those binaries are tracked in
[docs/specs/completion-coverage-matrix-v1.md](docs/specs/completion-coverage-matrix-v1.md).

| Area | Binaries | Use when |
| ---- | -------- | -------- |
| API testing | `api-rest`, `api-gql`, `api-grpc`, `api-websocket`, `api-test` | Run protocol-specific API checks or orchestrate a mixed API test suite. |
| Remote execution | `remote-cli` | Run a literal command or a local script over OpenSSH. |
| Git tooling | `git-scope`, `git-cli`, `git-summary`, `git-lock` | Inspect changes, run Git helper flows, summarize commits, or manage repo-local commit locks. |
| Forge automation | `forge-cli`, `github-app-cli` | Drive PR/MR + Issue lifecycle and repository label catalog maintenance on GitHub (via `gh`) or GitLab (via `glab`), or mint GitHub App installation tokens. |
| Agent policy and evidence | `agent-runtime`, `agent-hook`, `agent-memory`, `agent-out`, `agent-session`, `agent-scope-lock`, `agent-run`, `test-first-evidence`, `web-evidence`, `browser-session`, `canary-check`, `docs-impact`, `heuristic-inbox`, `model-cross-check`, `repo-retro`, `review-evidence`, `review-specialists`, `skill-usage`, `evidence` | Render/install/audit runtime-kit surfaces, dispatch one shared cross-provider hook policy, manage local agent memory stores, run project commands through explicit env handling, allocate artifact paths, start tmux-backed agent sessions, enforce edit scope, inspect repo retrospectives, merge specialist review evidence, persist deterministic workflow evidence, or migrate and query the durable skill-usage evidence archive. |
| Commit delivery | `semantic-commit` | Run validated commit workflows. |
| Development log | `devlog` | Record durable outcomes in a repository development log, check its structural integrity, and search past decisions. |
| Research | `research-cli` | Search with a selected model provider, read bounded public URLs, or prepare cited briefs through a shared CLI/HTTP engine. |
| Provider lanes | `codex-cli`, `claude-cli`, `agy-cli` (read-only) | Run provider-specific diagnostics, auth checks, and workflow adapters. |
| Markdown rendering | `md-render` | Render `.md.tera` templates from JSON view data through the shared `nils-markdown` engine. |
| Desktop, media, and local utilities | `docker-tools`, `macos-agent`, `screen-record`, `image-processing`, `speech-test-cli`, `fzf-cli`, `secrets`, `zsh-kit` | Operate containers, automate desktop tasks, capture or convert media, generate or replay speech fixtures, use interactive shell helpers, manage the encrypted environment store, or bootstrap an operator-supplied Zsh repository at runtime. |
| Development-only/internal | `cli-template` | Validate packaging and new-crate patterns; excluded from user-facing completion obligations. |

## Workspace layout

Each crate is either a standalone CLI binary, a multi-binary crate, or a shared library used across the workspace.

### Shared foundations

- [crates/nils-common](crates/nils-common): Shared cross-CLI utilities (including markdown payload validation and markdown-table
  canonicalization helpers).
- [crates/nils-markdown](crates/nils-markdown): MiniJinja-backed Markdown template engine, shared helpers, golden-test harness, and
  opt-in `md-render` binary for rendering `.md.tera` templates from JSON view data.
- [crates/nils-build-info](crates/nils-build-info): Shared build metadata for workspace binaries.
- [crates/nils-provider-resume](crates/nils-provider-resume): Shared provider session-resume resolution.
- [crates/nils-scrub](crates/nils-scrub): Shared secret-redaction primitives.
- [crates/nils-term](crates/nils-term): Terminal UX helpers (TTY detection + progress rendering on stderr).
- [crates/nils-test-support](crates/nils-test-support): Test-only helpers for deterministic workspace integration tests.
- [crates/cli-template](crates/cli-template): Minimal example CLI for validating packaging and new-crate patterns.

### API testing stack

- [crates/api-testing-core](crates/api-testing-core): Shared library for the API testing CLIs (config/auth, history, reporting).
- [crates/api-rest](crates/api-rest): REST request runner from JSON request specs, with history + Markdown reports.
- [crates/api-gql](crates/api-gql): GraphQL operation runner for `.graphql` files (variables, history, reports, schema).
- [crates/api-grpc](crates/api-grpc): gRPC request runner from JSON specs, with history + Markdown reports.
- [crates/api-websocket](crates/api-websocket): Deterministic WebSocket request runner with history + Markdown reports.
- [crates/api-test](crates/api-test): Suite runner that orchestrates REST/GraphQL/gRPC/WebSocket cases and outputs JSON (and optional
  JUnit).

### Git tooling

- [crates/git-scope](crates/git-scope): Git change inspector (tracked/staged/unstaged/untracked/commit) with tree + optional file printing.
- [crates/git-cli](crates/git-cli): Git tools dispatcher (utils/reset/commit/branch/ci/open).
- [crates/git-summary](crates/git-summary): Per-author contribution summaries over a date range (adds/dels/net/commits).
- [crates/git-lock](crates/git-lock): Label-based commit locks per repo (lock/list/diff/unlock/tag).
- [crates/forge-cli](crates/forge-cli): Provider-neutral forge CLI wrapping `gh` / `glab` for
  PR/MR + Issue lifecycle, repository label catalog maintenance, CI
  wait-checks, and the `pr deliver` macro
  (open draft → CI green → ready → merge).
- [crates/github-app-cli](crates/github-app-cli): GitHub App installation-token helper for provider automation.

### Desktop, media, and local utility CLIs

- [crates/docker-tools](crates/docker-tools): Docker helper commands for local container workflows.
- [crates/macos-agent](crates/macos-agent): macOS desktop automation primitives for app/window discovery, input actions, screenshot, and
  wait helpers.
- [crates/fzf-cli](crates/fzf-cli): Interactive `fzf` toolbox for files, Git, processes, ports, and shell history.
- [crates/zsh-kit](crates/zsh-kit): Runtime entrypoint for cloning/updating an operator-supplied Zsh repository, validating its setup hook,
  optionally writing `ZDOTDIR` bootstrap state, and dispatching shell-specific setup back to the repository.
- [crates/image-processing](crates/image-processing): Image conversion CLI for `svg/png/webp/jpg` plus SVG validation with JSON/report outputs.
- [crates/screen-record](crates/screen-record): macOS ScreenCaptureKit + Linux (X11) recorder for a single window or display with optional
  audio.
- [crates/secrets](crates/secrets): Encrypted environment-store discovery and maintenance commands.
- [crates/speech-test-cli](crates/speech-test-cli): Explicit paid TTS fixture generation, human review, and hash-verified replay
  against a configured ASR endpoint.

### Agent policy and evidence tooling

- [crates/devlog](crates/devlog): Development log CLI (`devlog`) for entry creation, structural integrity checks, month-index
  sync, and literal search over `docs/devlog` or `docs/source/devlog`.
- [crates/agent-runtime](crates/agent-runtime): Runtime-kit tooling binary (`agent-runtime`) for render, install, doctor,
  audit-drift, runtime state maintenance, skill listing, and PR/MR body rendering.
- [crates/agent-memory](crates/agent-memory): Local agent memory-store resolver and manager (`path`, `index`, `init-agent`,
  `init-persona`, `doctor`, `completion`).
- [crates/agent-out](crates/agent-out): Canonical `$AGENT_HOME/out/` path generator and layout auditor for agent workflow artifacts.
- [crates/agent-session](crates/agent-session): tmux-backed Codex, Claude Code,
  and Antigravity CLI session launcher with lifecycle controls, coordination,
  mailbox, lineage, and [provider permission scopes](crates/agent-session/docs/specs/agy-provider-design.md#provider-permission-scopes).
- [crates/agent-hook](crates/agent-hook): shared, versioned Codex/Claude hook policy dispatcher and setup owner.
- [crates/agent-scope-lock](crates/agent-scope-lock): Deterministic edit-scope lock CLI for agent workflows (`create`, `read`,
  `validate`, `clear`).
- [crates/research-cli](crates/research-cli): Provider-selectable search, bounded public URL reading, and cited briefs through one
  CLI/HTTP engine (`search`, `read-url`, `brief`, `serve`, `completion`).
- [crates/remote-cli](crates/remote-cli): Non-interactive OpenSSH command and script execution.
- [crates/web-evidence](crates/web-evidence): Redacted static HTTP evidence capture for agent workflows (`capture`, `completion`).
- [crates/nils-evidence](crates/nils-evidence): Durable workflow-evidence archive and query CLI (`evidence`).
- [crates/agent-workflow-primitives](crates/agent-workflow-primitives): Multi-binary local-first agent workflow primitives
  (`agent-run`, `browser-session`, `canary-check`, `docs-impact`, `heuristic-inbox`, `model-cross-check`, `repo-retro`,
  `review-evidence`, `review-specialists`, `skill-usage`, `test-first-evidence`).

### Planning, delivery, and provider lanes

- [crates/agy-cli](crates/agy-cli): Read-only companion to the Antigravity CLI (`auth status`, `models`, `usage`, `completion`).
- [crates/claude-cli](crates/claude-cli): Provider-specific CLI lane for Claude workflows and usage/auth adapters.
- [crates/codex-cli](crates/codex-cli): Provider-specific CLI for OpenAI/Codex workflows (auth, diagnostics, execution flows, Starship),
  with adapters over `nils-common::provider_runtime`.
- [crates/semantic-commit](crates/semantic-commit): Helper CLI for staged context, Semantic Commit validation, commit amend, and cleanup commit workflows.

## Shared helper policy (`nils-common`)

Contributors should treat `nils-common` as the shared helper boundary for cross-CLI primitives.

- Put reusable, domain-neutral helpers in [crates/nils-common](crates/nils-common).
- Keep crate-local adapters for user-facing copy, warning style, exit-code mapping, and CLI-specific UX policy.
- During migration, preserve parity by keeping output text/warnings/colors/exit behavior byte-for-byte stable.
- Characterize behavior with tests before moving helper logic, then re-run affected crate tests after migration.

Detailed scope, API examples, migration conventions, and non-goals are documented in
[crates/nils-common/README.md](crates/nils-common/README.md).

Finalized shared-crate boundary and extraction lane ownership are tracked in
[docs/specs/workspace-shared-crate-boundary-v1.md](docs/specs/workspace-shared-crate-boundary-v1.md).

Workspace doc retention scope and delete/keep decisions are tracked in
[docs/specs/workspace-doc-retention-matrix-v1.md](docs/specs/workspace-doc-retention-matrix-v1.md).

## Shell wrappers and completions

Canonical completion architecture and contributor validation live in
[docs/runbooks/cli-completion-development-standard.md](docs/runbooks/cli-completion-development-standard.md). Use
[DEVELOPMENT.md](DEVELOPMENT.md) for required delivery checks.

Completion obligation coverage is tracked in
[docs/specs/completion-coverage-matrix-v1.md](docs/specs/completion-coverage-matrix-v1.md).

Assets:

- [completions/zsh/](completions/zsh/): zsh completions (plus `aliases.zsh`)
- [completions/bash/](completions/bash/): bash completions (plus `aliases.bash`)
- [wrappers/](wrappers/): dev-only wrapper scripts

Local shell setup:

1. Zsh: add [completions/zsh/](completions/zsh/) to your `fpath`, then run `compinit` in your shell init.
2. Zsh (optional): `source completions/zsh/aliases.zsh` (see [completions/zsh/aliases.zsh](completions/zsh/aliases.zsh))
3. Bash: copy `completions/bash/<command>` into your bash-completion directory, or source them from your shell init.
4. Bash (optional): `source completions/bash/aliases.bash` (see [completions/bash/aliases.bash](completions/bash/aliases.bash))
5. Dev-only: add [wrappers/](wrappers/) to your PATH (or symlink wrapper scripts into a bin directory).

## Local install from source

Build release binaries into the default local bin directory:

```bash
./scripts/install-local-release-binaries.sh
```

Install only a specific binary:

```bash
./scripts/install-local-release-binaries.sh --bin git-scope
```

The default destination is `~/.local/nils-cli/bin`; add it to `PATH` when needed:

```bash
export PATH="$HOME/.local/nils-cli/bin:$PATH"
```

## GitHub Releases

Prebuilt release tarballs are published from `v*` tags after CI verifies the
tagged commit. Download the matching `nils-cli-<tag>-<target>.tar.gz` asset from
[GitHub Releases](https://github.com/sympoies/nils-cli/releases), extract it,
and add `<extract_dir>/bin` to your `PATH`.

Prebuilt releases support `x86_64-unknown-linux-gnu`,
`aarch64-unknown-linux-gnu`, and `aarch64-apple-darwin`. Intel macOS
release artifacts are no longer supported. Each archive has a matching
`.tar.gz.sha256` sidecar. Both Linux targets require
[glibc 2.39 or newer](scripts/ci/check-release-glibc.py)
(Ubuntu 24.04 baseline).

Release archives include the compiled binaries, shell completions, aliases,
license file, and third-party license/notice artifacts. After extracting release
assets, follow the same setup flow from
["Shell wrappers and completions"](#shell-wrappers-and-completions).

## Development and maintainer workflows

Use [DEVELOPMENT.md](DEVELOPMENT.md) for maintenance principles and the routine
workflow. Detailed setup, validation lanes, generated artifacts, release
maintenance, and crates.io publishing live in the
[workspace maintenance reference](docs/runbooks/workspace-maintenance-reference.md).

New CLI crate onboarding is documented in
[docs/runbooks/new-cli-crate-development-standard.md](docs/runbooks/new-cli-crate-development-standard.md).
The [workspace documentation index](docs/README.md) lists every workspace
runbook and spec by task.
