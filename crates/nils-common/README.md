# nils-common

`nils-common` is the workspace shared helper crate for cross-CLI primitives.

Primary constraint: shared helpers must preserve behavioral parity for each consuming CLI. Moving logic into this crate must not change
user-facing output text, warnings, color behavior, or exit-code contracts.

## Shared helper policy

Workspace-wide shared-crate boundary and extraction-lane decisions are documented in
[`docs/specs/workspace-shared-crate-boundary-v1.md`](../../docs/specs/workspace-shared-crate-boundary-v1.md).
Workspace-level keep/delete ownership decisions are tracked in
[`docs/specs/workspace-doc-retention-matrix-v1.md`](../../docs/specs/workspace-doc-retention-matrix-v1.md).

### What belongs in `nils-common`

- Reusable helper logic used by multiple CLI crates.
- Domain-neutral primitives (process/env/shell/git/clipboard/fs internals).
- APIs that return structured results and let callers own final UX text.
- Behavior that can be covered by deterministic unit tests.

### What stays crate-local

- User-facing warning/error text (including emoji/prefix wording).
- Exit-code mapping and command-level failure policy.
- CLI-specific command composition and UX defaults.
- Product/business/domain flows that only make sense in one crate.
- GitHub issue/PR command orchestration. Cross-CLI identity credential verification is owned by `forge_identity`.

## Modules and purpose

- `lifecycle::decide` evaluates the first unconfirmed step for session and forge operations. Callers supply an authenticated actor,
  action-bound policy and facts, authoritative samples and receipts, and Unix time in seconds. Session identities require a machine,
  session ID and incarnation. Review ledgers use `HandoffIdentity`, which holds a validated session digest and reports unavailable
  machine and incarnation fields as null with a reason. The adapter authenticates the caller and proves retirement separately.
  `HandoffAction` binds assignment, surrender or recovery to one step and one proposed record digest. Its policy checks assignment
  generation and ledger revision independently. Only assignment can start an empty ledger. Surrender and recovery require a
  predecessor and an existing assignment. Action and policy intent comparisons report opaque digests.
  `Eligible` permits execution, `Complete` ends the plan, `Denied` requires resolving a blocker, `EvidenceNeeded` requests fresh evidence,
  `Changed` requests recomputation, and `Reconcile` requires readback. Known blockers take precedence over missing evidence.
  Equivalent fresh samples preserve the candidate ID. Adapters revalidate it and the expected versions under their native write guards.
  Adapters own authentication, locking, conditional writes, and authoritative readback. Use opaque identifiers and reason codes only.
- `worktree_lifecycle`: private, canonical checkout-keyed cross-process exclusion
  shared by session startup and worktree removal. Immediate lock contention
  returns a structured result; callers own error text and retain the RAII guard
  through launch/registration/rollback or deletion. Persistent lock files use
  the shared session state root and must not be unlinked.
- `secret_file_lock` provides [credential locks](#credential-locks) for one or more paths. `codex-cli auth remove` uses the single-file lock.
- `forge_identity`: optional strict user policy, shared principal/profile resolution, credential actor verification, process-local
  Git identity, dedicated replay-commit authorization/execution, and private metadata audit;
  [contract](docs/specs/forge-identity-policy-v1.md). Replay binds the original branch's remote while detached;
  generic Git preparation continues to refuse raw history replay.
- `session_binary`: the session binary name every call site shares (`NAME`, `agent-session` unless the workspace is built with
  `NILS_SESSION_BIN_NAME` set to another file name) and the `PATH` lookup for it.
- `env`: truthy parsing helpers, env-presence checks, `NO_COLOR` and prompt-segment color toggles, duration parsing, and trimmed non-empty
  env lookup.
- `shell`: POSIX single-quote escaping (with selectable escape style) and ANSI stripping modes.
- `bounded_process`: runs child processes with time and output limits. Consumers: `claude-cli` and `agy-cli`.
- `process`: command execution wrappers (`run_output`/`run_checked`/`run_stdout_trimmed`/`run_status_*`), PATH lookup helpers, and headless
  browser-launch detection.
- `git`: `git` command wrappers for repo probes, `rev-parse` helpers, staged-path listing, name-status-z parsing, lockfile detection, and
  scope suggestion primitives for commit tooling.
- `clipboard`: best-effort clipboard copy with explicit tool priority.
- `fs`: lexical path normalization and repository-relative resolution, atomic write, timestamp write/remove, UTF-8 text write, SHA-256
  hashing, and cross-platform replace helpers with structured errors.
- `markdown`: markdown payload validation (with violation reporting), markdown-table-safe cell canonicalization, markdown heading/code-block
  rendering, and stable JSON pretty-format helpers used by orchestration/reporting CLIs.
- `agent_attribution`: the single definition of agent self-attribution markers (generator marker lines, model / vendor `Co-Authored-By`
  trailers) plus a markdown-aware scan and a verbatim per-line predicate pair, shared by `semantic-commit`'s blocked-message rules and
  `forge-cli`'s provider-egress Rule 17.
- `provider_runtime`: provider-runtime substrate (paths, profiles, auth persistence, exec invocation, JSON/JWT helpers, structured errors)
  used by the Codex CLI without provider-specific UX copy.
- `provider_runtime::active_guard`: the shared rule for replacing a login. A provider CLI reads the outgoing login and compares
  it with its stored profiles under the [credential locks](#credential-locks). `protect` then archives a login whose refresh
  token would be lost in `<secret-dir>/recovery/` (directory `0700`, files `0600`, named by content digest, never overwritten).
  On an error the caller must keep the login. Provider parsing and user-facing text stay in the CLI.
- `provider_usage`: stable provider-neutral usage failure reasons plus HTTP/message classification; callers retain provider-specific UX copy.
- `rate_limits`: shared `diag rate-limits` orchestration. `driver::run` owns flag validation, target selection, `--all`, `--async`,
  `--watch`, `--jobs`, and the JSON collection envelopes; `schema` owns the `*.diag.rate-limits.v1` result shape; `table` renders the
  all-accounts table; `values` owns the per-target cache entry format and one-line summary. Providers plug in their usage client, cache
  location, and single-target mode through `RateLimitsProvider` and supply wall-clock time and local-time formatting, so the module stays
  deterministic. Consumers: `codex-cli` and `claude-cli` `diag rate-limits`.
- `rate_limits_ansi`: shared rate-limit table cell formatting (current-profile coloring and percent-band coloring) honoring `NO_COLOR`.
- `usage_cache_policy`: deterministic usage-cache display eligibility with a fixed 600-second ceiling and bounded future-clock tolerance;
  provider adapters own timestamp conversion.

The crate also exposes a tiny top-level `greeting(name: &str) -> String` helper used by `cli-template` for the new-crate smoke test.

## API examples

`env`:

```rust
use nils_common::env;

let prompt_segment_enabled = env::env_truthy_or("AGENTS_CLI_PROMPT_SEGMENT", false);
let no_color = env::no_color_enabled();
let maybe_agent_home = env::env_non_empty("AGENT_HOME");
println!("prompt_segment={prompt_segment_enabled}, no_color={no_color}");
```

`shell`:

```rust
use nils_common::shell::{self, AnsiStripMode, SingleQuoteEscapeStyle};

let quoted = shell::quote_posix_single_with_style("a'b", SingleQuoteEscapeStyle::Backslash);
let plain = shell::strip_ansi("\x1b[31mred\x1b[0m", AnsiStripMode::CsiSgrOnly);
assert_eq!(quoted, "'a'\\''b'");
assert_eq!(plain, "red");
```

`process`:

```rust
use nils_common::process;

assert!(process::cmd_exists("git"));
let git_path = process::find_in_path("git").expect("git should be on PATH");
let out = process::run_stdout_trimmed(git_path.to_string_lossy().as_ref(), &["--version"])
    .expect("git --version should run");
println!("{out}");
```

`git`:

```rust
use nils_common::git;

let inside = git::is_inside_work_tree().expect("git check should run");
if inside {
    let root = git::repo_root().expect("repo root check");
    let staged = git::staged_name_only().expect("staged list");
    let scope = git::suggested_scope_from_staged_paths(&staged);
    println!("repo root: {root:?}");
    println!("suggested scope: {scope}");
}
```

`clipboard`:

```rust
use nils_common::clipboard::{copy_best_effort, ClipboardOutcome, ClipboardPolicy, ClipboardTool};

let tool_order = [
    ClipboardTool::Pbcopy,
    ClipboardTool::WlCopy,
    ClipboardTool::Xclip,
    ClipboardTool::Xsel,
    ClipboardTool::Clip,
];
let outcome = copy_best_effort("hello", &ClipboardPolicy::new(&tool_order));

if matches!(
    outcome,
    ClipboardOutcome::SkippedNoTool | ClipboardOutcome::SkippedFailure
) {
    eprintln!("clipboard copy unavailable; keep crate-local fallback messaging");
}
```

`fs`:

```rust
use nils_common::fs::{self, AtomicWriteError, SECRET_FILE_MODE};
use std::path::Path;

fs::write_atomic(Path::new("cache/auth.json"), br#"{"ok":true}"#, SECRET_FILE_MODE)?;
fs::write_timestamp(
    Path::new("cache/auth.json.timestamp"),
    Some("2026-02-01T00:00:00Z\n"),
)?;
let digest = fs::sha256_file(Path::new("cache/auth.json"))?;

if let Err(AtomicWriteError::CreateParentDir { path, .. }) =
    fs::write_atomic(Path::new("/tmp/demo.json"), b"{}", SECRET_FILE_MODE)
{
    eprintln!("parent directory error: {path:?}");
}

println!("sha256={digest}");
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Migration conventions for parity

When introducing a shared helper at a call site:

1. Add or keep characterization tests in the caller crate first.
2. Move only primitive logic; keep a crate-local adapter for message formatting and exit-code mapping. For `write_atomic` /
   `write_timestamp` / `sha256_file` migrations, map structured errors back to existing crate-local UX text.
3. Preserve existing quote/ANSI mode choices and `NO_COLOR` behavior.
4. Keep tool/command fallback order identical (for example clipboard tool order, git probe fallback behavior).
5. Re-run crate tests that cover the touched command paths before merging.

## Non-goals

These mirror the workspace shared-crate-boundary spec
([`docs/specs/workspace-shared-crate-boundary-v1.md`](../../docs/specs/workspace-shared-crate-boundary-v1.md)) at the crate level:

- Moving provider-specific message wording, JSON envelope copy, or exit-code mapping into `nils-common`.
- Moving Codex-specific secret-dir rules into shared primitives without a second live consumer.
- Treating `nils-term` as a generic runtime helper crate; progress bars, spinners, and TTY presentation policy stay in `nils-term`.
- Defining CLI-specific UX copy, warning templates, or emoji policy.
- Owning command-level business logic for a single CLI.
- Owning shared GitHub operation adapters such as `nils-common::github` (keep crate-local adapters).
- Hiding meaningful behavior differences that should remain explicit in local adapters.
- Keeping compatibility-only wrappers once shared helpers are canonical.
- Replacing specialized shared crates such as `api-testing-core`, `nils-term`, or `nils-test-support`.

## Docs

- [Docs index](docs/README.md)
- [markdown helpers contract v1](docs/specs/markdown-helpers-contract-v1.md)

## Credential locks

`secret_file_lock::lock_path` canonicalizes the existing parent directory and appends the original filename.
The credential itself can be absent. Two paths through aliases of the same directory therefore share one lock.

- With `CODEX_AUTH_LOCK_DIR` unset, append `.lock` to the credential path. For example, `auth.json` uses `auth.json.lock`.
- With `CODEX_AUTH_LOCK_DIR` set, use an existing private directory shared by all participants. Hash the normalized absolute
  credential path as raw Unix bytes with SHA-256, without a trailing newline or NUL. Use the 64 lowercase hex digits followed by
  `.lock` as the filename there. For an existing credential, require the exact filename bytes listed in its parent directory
  before hashing, even on case-insensitive filesystems. For a missing credential, use the intended filename.
  A spelling mismatch, resolution error or open error aborts acquisition.

### Protocol for external writers

All writers must use the same path configuration and a filesystem with shared advisory `flock` semantics.
Coordinate any change to the override while writers are stopped. Lock files are permanent. **Never delete a lock file**,
even after a crash. A new file at the same name would let two writers lock different inodes.

1. Discover the active login and stored profiles involved in the update. Include every destination of a dependent sync.
   Resolve their lock paths as above, deduplicate them, then sort by ascending absolute **lock path bytes**.
2. Start one ten-second monotonic deadline for the entire acquisition. Open each lock file in order with
   `O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC` and mode `0600`, without truncation. Try
   `flock(fd, LOCK_EX | LOCK_NB)` immediately. On contention or interruption, wait up to 50 ms or the remaining
   budget, whichever is shorter. Check the deadline before retrying. On timeout or any other error, close every
   descriptor acquired so far and abort without writing.
3. Recheck paths, identities and the matching set under the locks. Read the current credentials again. Abort if a
   required path falls outside the set. Reuse the held descriptors in nested operations. Never extend the set or
   acquire a lock twice. Keep the locks through the token exchange, reread, merge, atomic replacement, timestamp
   and any dependent sync. Check identity and refresh input again before applying a response.
4. Close all lock descriptors to release the locks, including on errors. Fetch over SSH before acquiring local locks.
   On the authority, capture the access-only payload before releasing locks and write it to stdout after release.

For example, suppose `/srv/example` is already canonical and the active login is `/srv/example/auth.json`.
The default lock is `/srv/example/auth.json.lock`. With `CODEX_AUTH_LOCK_DIR=/srv/locks`, the input to SHA-256
is exactly the 22 bytes of `/srv/example/auth.json`. The lock is
`/srv/locks/fd6d07d6b6c1d609404e7a0c15c242b3e92b7ea0e2994b5b23b2570e6ef6169a.lock`.
