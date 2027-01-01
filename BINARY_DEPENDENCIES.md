# External Tooling Dependencies

This document defines the external binaries and script-level tools used by the `nils-cli` workspace,
and provides recommended installation commands for Homebrew (macOS) and Linuxbrew (Linux).

## Scope and Intent

- Focus: runtime dependencies invoked by workspace CLIs, plus development/test tooling used by repo workflows.
- Source of truth: crate READMEs, runtime process invocations (`Command::new(...)`), and repository scripts.
- Goal: make environment setup predictable for contributors and CI-like local validation.

Prebuilt releases support `x86_64-unknown-linux-gnu`,
`aarch64-unknown-linux-gnu`, and `aarch64-apple-darwin`. Intel macOS
release artifacts are no longer supported. Each archive has a matching
`.tar.gz.sha256` sidecar.

## 1. Runtime Dependencies (Core)

These tools are required for common command paths. Each row is anchored to at least one
`Command::new(...)` (or equivalent `shared_process` / `ProcessRequest`) call site in `crates/*/src`.

| Tool | Used By | Requirement Level | Install (brew/linuxbrew) |
| --- | --- | --- | --- |
| `git` | `git-scope`, `git-cli`, `git-summary`, `git-lock`, `repo-retro`, `semantic-commit` (via `git-scope`), `agent-session` checkout-origin discovery and canonical checkout lifecycle identity (`/usr/bin/git` for Git cwd), `agent-hook finish-line` repository identity discovery, `forge-cli` reconstruction of omitted residual text patches, `codex-cli`, `claude-cli agent commit`, `fzf-cli git-*`, `zsh-kit setup`, `zsh-kit plugin *`, `heuristic-inbox deliver` | Required | `brew install git` |
| `/bin/bash` | `agent-hook finish-line run` exact-validation and ordinary foreground-command execution for `unsandboxed` and `danger-full-access` runners; the fixed path must be a root-owned, executable, non-symlink regular file that is not group/world-writable | Required for those finish-line runner modes | Normally preinstalled at the fixed system path |
| `/usr/bin/systemd-run`, `/usr/bin/systemctl` | `agent-hook finish-line` Linux activation, repository code-gate scope/slice memory controls, transient-user-cgroup execution, exact runner/config/control FD delivery through `OpenFile`, bounded cancellation, and quiescent-unit/cgroup inspection; both fixed paths must be root-owned, executable, non-symlink regular files that are not group/world-writable. | `open` requires trusted binaries, procfs, cgroup v2, and a working user manager; confined execution additionally requires unprivileged user namespaces. Execution also requires memfd sealing, non-dumpable runner/supervisor isolation, pidfd, and systemd `OpenFile` support. Missing or untrusted containment fails closed; non-Linux activation is unsupported | Normally provided by the systemd package |
| `fzf` | `fzf-cli` interactive commands | Required (for `fzf-cli`) | `brew install fzf` |
| `grpcurl` | `api-grpc` unary backend (via `api-testing-core::grpc::runner`); overridable with `GRPCURL_BIN` | Required (for `api-grpc call` / suite gRPC cases) | `brew install grpcurl` |
| `ffmpeg` | `screen-record` on Linux (X11 + Wayland portal capture, audio mux) | Required on Linux | `brew install ffmpeg` |
| `codex` | `codex-cli auth login` and `codex-cli agent *` flows | Required for `codex-cli` runtime | Install from official Codex distribution |
| `agy` | `agy-cli auth status`, `models`, `usage`, and `diag rate-limits --all` | Required for provider queries; authentication reports when it is unavailable. Override with `AGY_CLI_BIN` | Install the Antigravity CLI |
| `claude` | `claude-cli agent *`, `auth *`, `agent resume`, and the native usage fallback; `diag rate-limits` and `auth reset-rate-limits` read its `--version` for the User-Agent | Required for those `claude-cli` flows; the version read falls back to a pinned default | Install from official Claude Code distribution |
| `claude-cli` | `agent-session serve` Claude generation recovery | Required for automatic verification of a published credential through a live read-only usage request. If unavailable or unverified, the session stays quarantined | Install the matching nils-cli binary |
| `semantic-commit` | `claude-cli agent commit` and `codex-cli agent commit` safe commit paths | Required for those agent commit flows | Install the matching nils-cli `semantic-commit` binary |
| `ssh` | `codex-cli auth remote pull`; `claude-cli auth remote pull`; `macos-agent --host` fixed-command JSON transport; `remote-cli exec` and `shell` | Required for those remote flows | Usually preinstalled (`brew install openssh`) |
| `ssh-keyscan` | `remote-cli exec` and `shell` with `--via crew`: scans the crew route's host key and checks its SHA256 fingerprint | Required for `--via crew`; a missing scanner refuses before ssh starts (`crew-host-key-scan-failed`). The default ssh path does not use it | Usually preinstalled (`brew install openssh`) |
| `ssh-keygen` | `agent-session` cross-host resume evidence verification with pinned Ed25519 allowed signers | Required for SSHSIG evidence; the configured absolute executable must support OpenSSH `-Y` operations or verification refuses | Usually preinstalled (`brew install openssh`) |
| `curl` | locked Peekaboo asset download for `macos-agent backend install`; the forge identity `github_app` credential token exchange (`nils-common`, JWT on stdin) | Required for those flows | Usually preinstalled (`brew install curl`) |
| `/bin/ps` | `claude-cli` nested CLI usage-probe timeout cleanup on non-Linux Unix | Required for reliable descendant cleanup on macOS/BSD; Linux reads `/proc` directly | Usually preinstalled |
| `zstd` | `agent-memory` monthly close, compressed reads and late appends | Required for compressed months. Live writes to an unavailable compressed month spool for retry | `brew install zstd` |
| `tmux` >= 3.4 | `agent-session` start/run/resume/attach/glance/send/delete/serve flows | Required for tmux-backed `agent-session` runtime; older versions are unsupported | `brew install tmux` (or `brew upgrade tmux`); verify `tmux -V` reports 3.4 or newer |
| `agent-hook` | `agent-session activity setup` compatibility forwarder | Required only for provider registration through the retained setup command; override lookup with `AGENT_HOOK_BIN` | Install the matching `nils-agent-hook` package |
| `agent-session` | `agent-hook` policies using `agent-session.activity.v1` | Required when the policy records managed activity | Install the matching `nils-agent-session` package |
| `sops` | `secrets pull/add/edit` encryption and decryption flows | Required for `secrets` runtime | `brew install sops` |
| `security` | `claude-cli prompt-segment` Keychain credential lookup; `claude-cli auth save` login lookup and `auth use` / `auth remote pull` Keychain projection | Required on macOS unless `CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN` / `CLAUDE_PROMPT_SEGMENT_CREDENTIALS_JSON` is supplied; auth projection degrades to file-only with `--keychain off` or `CLAUDE_AUTH_KEYCHAIN=off` | Preinstalled on macOS |
| `docker` | `docker-tools container *`, `docker-tools run *`, and Docker Compose v2 resolution for `docker-tools compose down` | Required for `docker-tools` Docker-backed commands | `brew install docker` |
| `tar`, `unzip` | Inspect and extract the exact locked Peekaboo CLI/app archives for `macos-agent backend install` | Required for `macos-agent backend install` | Usually preinstalled (`brew install gnu-tar unzip`) |
| `lipo`, `codesign`, `spctl` | Architecture, exact signing-identity, CLI notarization assessment, and mandatory app Gatekeeper/notary verification for the locked Peekaboo v4.9.6 backend (with exact v4.8.0 and v4.4.0 rollback); the exact v4.2.2 and v3.9.3 tuples are recognized only to authenticate an in-place upgrade | Required on macOS for strict install/verify/doctor | Preinstalled with macOS/Xcode command-line tools |
| `lsof`, `/usr/bin/osascript` | Refuse in-use cached backend deletion and reconcile adapter-owned running app instances | Required for backend prune and app lifecycle operations on macOS | Preinstalled on macOS |
| `open` | Launch the stable, adapter-owned Peekaboo app runtime | Required for `macos-agent --runtime app` | Preinstalled on macOS |
| `agent-session` | `forge-cli pr review-handoff transfer-coordinator` and subsequent coordinator actions | The sibling executable authenticates the coordinator and supplies the live board for transfer. Missing proof refuses the write. | Install matching binaries together before the first transfer |
| `agent-session` | `forge-cli pr review-handoff recover --reason coordinator-retired` lifecycle proof | Coordinator takeover requires fresh session-board evidence from an available source. Oversized views use machine and live filters. Executable override `FORGE_CLI_AGENT_SESSION_BIN` | Install the matching `nils-agent-session` package |
| `gh` | `git-cli open *` GitHub helpers, `forge-cli` GitHub backend | Required for GitHub-facing flows | `brew install gh` |
| `gpg` | Policy-enabled shared Git commits and `forge-cli identity doctor` | Required only for configured OpenPGP signing; missing or unmatched secret signing keys refuse | Install GnuPG through the platform package manager |
| `glab` | `forge-cli` GitLab backend, including `glab api` for MR checks/wait/merge and inbox reads | Required for GitLab-facing `forge-cli` flows | `brew install glab` |
| `direnv` | `agent-run exec` project environment activation for applicable `.envrc` / `.env` files | Required when a project env file applies and `--direnv` is not `off` | `brew install direnv` |

### 1.1 `image-processing` runtime policy

- `convert --in` and `svg-validate`:
  - Rust-backed (`image` decode/encode for raster inputs, `usvg`/`resvg` for SVG inputs).
  - No external runtime binary requirement.

### 1.2 `api-websocket` transport runtime dependency policy

- `api-websocket` uses an in-process Rust transport (`tungstenite`) via `api-testing-core`.
- No external adapter binary (for example `websocat`) is required for `api-websocket call` or suite websocket cases.

## 2. Runtime Dependencies (Optional / Degradation Paths)

These tools enable richer behavior. Missing tools typically trigger fallback behavior or reduced UX.
Each row is anchored to at least one `Command::new(...)` / `find_in_path` / `cmd_exists` call site
in `crates/*/src`.

| Tool | Behavior Impact | Install (brew/linuxbrew) |
| --- | --- | --- |
| `file` | MIME-based binary detection in `git-scope` and `git-cli commit context` | Usually preinstalled |
| `forge-cli` | Optional `git-cli worktree remove --forge-delivery` merged PR evidence; missing CLI, auth, network, or objects keeps the cached undelivered result | Install the matching `nils-forge-cli` package |
| `lsof` | Preferred backend for `fzf-cli port` (fallback: `netstat`); required for `fzf-cli kill-port`; collision inventory for `git-cli worktree remove` on non-Linux platforms (Linux uses readable procfs with visibility warnings; non-Linux inode-selected scans retain shared hardlink aliases and fail closed on probe errors or diagnostics) | `brew install lsof` |
| `netstat` | Fallback backend for `fzf-cli port` when `lsof` is missing | Usually preinstalled |
| `bat` | Syntax-highlighted previews in `fzf-cli file` / `directory` (invoked via fzf preview shell) | `brew install bat` |
| `vi` | Default editor for `fzf-cli` open / `git-commit` flows (override via `FZF_FILE_OPEN_WITH`) | Usually preinstalled |
| `code` | VS Code open mode for `fzf-cli` (`--vscode`), `git-commit --vscode`, and `open-changed-files` | macOS: `brew install --cask visual-studio-code` |
| `pbcopy` / `wl-copy` / `xclip` / `xsel` | Clipboard integration via `nils-common::clipboard` (used by `git-cli commit context`, `fzf-cli` block preview) | Linux: `brew install wl-clipboard xclip xsel` |
| `cwebp` | WebP encode path for `screen-record` macOS WebP screenshot fallback | `brew install webp` |
| `pactl` | Linux audio source discovery for `screen-record --audio ...` | `brew install pulseaudio` |
| `xdg-desktop-portal` + backend + PipeWire | Wayland portal capture path (`screen-record --portal`) | Prefer distro packages |
| `open` | macOS `open` invocation for `screen-record` permission prompts | Preinstalled on macOS |
| `openvpn` | Optional `forge-cli inbox --gitlab-vpn-check openvpn` readiness dependency probe; `forge-cli` never starts or stops VPN | `brew install openvpn` |
| `glab` `mr note create --resolvable` | `forge-cli pr review` on GitLab probes `glab mr note create --help` and picks the most capable note form: with `--resolvable` it posts a non-resolvable status note; with `create` but no `--resolvable` it drops only that flag; with no `create` subcommand it uses the bare `glab mr note <id>` form. Only the first avoids registering on the `pr merge` thread gate | `brew upgrade glab` |
| `docker-compose` | Fallback backend for `docker-tools compose down` when Docker Compose v2 is unavailable | `brew install docker-compose` |
| `systemd-run` | Optional `agent-session` tmux cgroup isolation when `AGENT_SESSION_TMUX_SCOPE=1` on Linux/systemd hosts; falls back to direct `tmux` when unavailable | Usually provided by systemd packages |

## 3. Development and Validation Toolchain

| Tool | Purpose | Recommended Install |
| --- | --- | --- |
| Rust toolchain (`cargo`, `rustc`, `rustfmt`, `clippy`) | Build/lint/test pipeline | `brew install rustup-init && rustup-init -y && rustup component add rustfmt clippy` |
| `cargo-nextest` | CI-style test execution | `cargo install cargo-nextest --locked` |
| `cargo-llvm-cov` | Coverage workflows | `cargo install cargo-llvm-cov --locked` |
| Node.js >=18 | Separate-root HTTP federation integration/installed-artifact fixture (builtins only) | `brew install node` |
| `zsh` | Required for emergency `agent-session serve` shells and `tests/zsh/completion.test.zsh` | `brew install zsh` |
| `python3` | `scripts/crates-io-status.sh`, `scripts/publish-crates.sh` | `brew install python` |
| `bash`, `awk`, `sed` | CI helper scripts in `scripts/ci/`; `scripts/ci/nils-cli-checks-entrypoint.sh` requires Bash 4.4 or newer | `awk` and `sed` typically preinstalled; the preinstalled Bash may be too old (macOS ships 3.2), so install a newer one (`brew install bash`) and invoke the entrypoint with it |
| `rg` (ripgrep) | Required by docs/CI audit scripts (for example `scripts/ci/docs-hygiene-audit.sh`) | `brew install ripgrep` |
| `bash-completion` | Bash completion loading (optional) | `brew install bash-completion` |
| `gh` | PR/release operations in GitHub-driven workflows | `brew install gh` |
| `cargo-deny` | Supply-chain audit (`scripts/ci/cargo-deny-audit.sh` and the `cargo-deny` CI job): RUSTSEC advisories + duplicate-version bans per `deny.toml` | `cargo install cargo-deny --locked` |
| `cargo-machete` | Optional unused direct-dependency scanner for stale-code cleanup sweeps | `cargo install --locked cargo-machete` |

## 4. Repository-Local Script Entry Points

These are repository scripts (not third-party packages):

- Install workspace binaries:
  - `./scripts/install-local-release-binaries.sh`
- Run default local changed-scope checks:
  - `bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast`
- Run full CI parity checks when needed locally:
  - `NILS_CLI_TEST_RUNNER=nextest bash scripts/ci/nils-cli-checks-entrypoint.sh`
- Supporting utilities:
  - `scripts/generate-third-party-artifacts.sh`
  - `scripts/workspace-bins.sh`
  - `scripts/ci/docs-placement-audit.sh`
  - `scripts/ci/docs-hygiene-audit.sh`
  - `scripts/ci/coverage-summary.sh`
  - `scripts/ci/coverage-badge.sh`

## 5. Recommended Install Profiles

### 5.1 Base contributor profile

```bash
brew install git gh glab fzf webp ffmpeg bat zsh python bash-completion rustup-init tmux sops
```

For tmux-backed `agent-session`, verify `tmux -V` reports **3.4 or newer**.
If an older tmux is installed, run `brew upgrade tmux`, or install a supported
version through the platform package manager or the
[upstream installation guide](https://github.com/tmux/tmux/wiki/Installing).
Ensure the supported executable is on `PATH`, or select it with `--tmux-bin`
or `AGENT_SESSION_TMUX_BIN` and check that executable's `-V` output. See the
[bounded compatibility evidence](crates/agent-session/README.md#runtime-requirements).

### 5.2 Linux extra profile (audio/clipboard/network ergonomics)

```bash
brew install lsof wl-clipboard xclip xsel pulseaudio
```

## 6. Linuxbrew Bootstrap (if `brew` is not installed)

```bash
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

After installation, initialize Linuxbrew in shell startup (example):

```bash
eval "$(/home/linuxbrew/.linuxbrew/bin/brew shellenv)"
```

## 7. Quick Environment Verification

```bash
for c in git gh glab fzf grpcurl file ffmpeg bat curl tmux sops ssh tar unzip; do
  if command -v "$c" >/dev/null 2>&1; then
    echo "[OK]   $c -> $(command -v "$c")"
  else
    echo "[MISS] $c"
  fi
done
```
