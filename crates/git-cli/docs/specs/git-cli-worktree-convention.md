# git-cli Worktree Convention

## Ownership

This is a crate-local specification for `git-cli worktree`.

## Path Convention

`git-cli worktree add <slug>` creates worktrees under:

```text
$AGENT_HOME/worktrees/<repo-key>/<branch-slug>
```

- `<repo-key>` is `<repo-basename>-<short-hash>`, where the short hash is a
  stable hash of the absolute repository root. This prevents collisions between
  repositories with the same basename.
- `<branch-slug>` is a filesystem-safe, lowercase slug derived from the user
  argument.
- Both modes select `<prefix>/<branch-slug>` from `--kind` and the slug.
  The default is `feat/<branch-slug>`. Only the built-in prefixes below are
  supported. Pass a slug without a prefix. An unknown kind or a slash in
  the slug is an error when opening an existing branch.

If `AGENT_HOME` is unset, the CLI falls back to
`${XDG_STATE_HOME:-$HOME/.local/state}/agent-runtime-kit`.

## Commands

- `git-cli worktree add <slug> [--from <ref> | --existing <commit-or-remote-branch>] [--kind <kind>] [--format text|json]`
- `git-cli worktree list [--format text|json]`
- `git-cli worktree remove <slug-or-path>` accepts `--expect-head <oid>`,
  `--require-clean`, `--ancestor-of <ref>`, `--safe`, `--forge-delivery`,
  `--acknowledge-backup-omissions`, and `--format text|json`.
- `git-cli worktree restore <backup-ref> [--path <dir>] [--format text|json]`
- `git-cli worktree backup list [--format text|json]`
- `git-cli worktree backup prune [--older-than <dur>] [--dry-run] [--format text|json]`
- `git-cli worktree prune [--format text|json]`
- `git-cli worktree go <slug-or-branch-or-path> [--shell] [--build] [--format text|json]`

`--kind` selects the branch prefix (`feature`->`feat/`, `bug`->`fix/`,
`chore`->`chore/`, `docs`->`docs/`, `ci`->`ci/`, `refactor`->`refactor/`,
`test`->`test/`);
default `feature`.

`remove` refuses primary, unmanaged, and unknown worktrees. `--safe` remains
accepted as a compatibility no-op. Removal prevents known collisions; it does
not require delivery, network, or provider access. Non-Linux removal requires
its bounded holder probe to complete without diagnostics.

### Opening an existing branch

Plain `add` creates a branch and refuses an existing branch with exit 65
and `branch-exists`. To reuse a local branch, give `--existing` a full
commit ID or a remote-tracking name. For example, to open `fix/topic`
when it matches `origin/fix/topic`, run the following command.

```bash
git-cli worktree add topic --kind bug --existing origin/fix/topic
```

This checks `refs/heads/fix/topic` against the cached
`refs/remotes/origin/fix/topic` without fetching. The two commits must
match exactly. A missing ref, a branch held in another worktree or a
non-empty target directory stops the operation before checkout. The error
identifies the holder or reports both commits when they differ.

To prevent Git from recreating a branch that disappears during checkout,
`add` starts detached at the local ref and attaches with `git switch --no-guess`.
It verifies HEAD after each step. A failed switch leaves the checkout at
the reported path for inspection. On `worktree-head-mismatch`, inspect that
worktree before continuing.
The command leaves it registered and reports both commits. Removing the
worktree by slug leaves the local branch in place.

### Delivery evidence

By default, `delivered` uses cached origin default-branch ancestry. Opt in to
`--forge-delivery` to query `forge-cli` for merged pull requests when ancestry
cannot prove delivery (including squash and rebase merges). This read-only
network lookup requires the same head branch, the cached default branch as
base, a merge timestamp, and a local HEAD equal to or an ancestor of the PR
head SHA. The checkout must be clean, including untracked files. Missing
objects, unavailable forge data, or extra local commits retain the conservative
undelivered result. No objects are fetched. The optional proof reports
`basis: merged-pull-request`, `pull_request`, and `head_sha`; ancestry proofs
retain `basis: cached-origin-default-ancestry`. Delivery evidence does not
bypass collision fencing or change backup behavior.

### Removal and holder checks

Linux process holders are matched by cwd, open-file, or mapping paths under
the target. Shared hard-linked files accessed through other paths do not count
as Linux holders solely because their inodes match.

Non-Linux platforms use `lsof -nP -F0pcfn +D <target> -x f` to select target inodes
before emitting output. Darwin can report a different hardlink name for a
mapped vnode, so selected records retain the target regardless of the reported
path. This deliberately permits conservative refusals for outside hardlink
aliases. The [upstream lsof FAQ](https://github.com/lsof-org/lsof/blob/master/docs/faq.md#why-doesnt-lsof-report-the-correct-hard-linked-file-path-name)
explains the hardlink naming limitation. Mappings remain covered after the file
descriptor closes. An unavailable, timed-out, oversized, malformed, or
diagnostic-bearing probe
retains the target with `removal-proof-unavailable`; it cannot authorize
removal. The existing probe time and output caps also bound directory scanning
and selected output.

It runs `git worktree remove --force` and prunes metadata from the primary
checkout. Removing the caller's current worktree leaves its parent shell in a
deleted directory; change to an existing directory afterwards.

When the target is an absolute path inside a linked worktree, `remove` resolves
the owning repository (the first entry of `git worktree list` run in that
path) instead of the caller's current directory. A session rooted in one
repository can therefore remove a finished managed worktree of another
repository. The managed-root, primary, dirty/unpushed, live-holder, and lease
checks run unchanged against the resolved repository. An absolute path that is
not inside any git worktree falls back to the caller's repository and is
refused as `worktree-not-found`. Worktrees under a previous managed root
(#2578) and conditional eligibility (#2362) are not changed.

Positive evidence retains the target with exit 65 and structured details:

| Code | Evidence |
| --- | --- |
| `removal-session-active` | Foreign running session cwd inside the target, or a foreign active claim/nonterminal operation bound to it |
| `removal-session-registry-incompatible` | The session ownership registry declares a schema this release cannot read (retired or newer), so a binding to the target cannot be ruled out |
| `removal-lease-active` | Foreign unexpired checkout lease |
| `removal-process-active` | Readable process cwd, open descriptor, or mapping inside the target, or a non-Linux target inode holder; details identify PID and command name |
| `removal-proof-unavailable` | A bounded non-Linux holder probe could not complete reliably; target retained |
| `removal-git-busy` | Target Git `index.lock`, `HEAD.lock`, or ref lock modified within the last hour |
| `removal-lifecycle-busy` | Another launch/removal holds the target lifecycle lock |

The caller's `AGENT_SESSION_ID` excludes its own session and ownership records;
its matching hashed checkout lease is released after preservation succeeds.
The CLI process and its ancestors are excluded from the process inventory.
Linux scans readable `/proc` cwd, fd, and maps surfaces independently; a denied
surface cannot hide a readable holder on another surface. Other platforms use
inode-selected `lsof` stdout. Linux unreadable processes (including
hidepid/nondumpable processes), unavailable or unknown registry data, and stale
Git locks produce receipt warnings. Non-Linux `lsof` diagnostics or probe
failures retain the target. This is a best-effort collision inventory: opaque holders
cannot be proven absent and may be missed. No elevated privilege is required.

Every removal failure carries `details.phase` (`fence`, `backup`, `remove` or
`prune`) and `details.worktree_mutation` (`none`, `started`, `unknown` or
`removed`). The fence and backup phases never change the target's tracked files
or real index.

If the destructive `git worktree remove` does not finish
(including the bounded-runner timeout), the command reports
`removal-remove-incomplete`. Only inside the original verified target and
registration, it rewrites tracked content that is missing but represented by the
snapshot (or HEAD when none was needed), installing each entry create-new and
no-follow so a replaced parent is refused and an entry that appears meanwhile is
kept.

Recovery never overwrites an existing entry, the real index, or paths omitted
from the snapshot (missing omissions are counted and reported), and it never
prunes or forces. `details.recovery` is `none-needed`, `restored`, `partial` or `failed`;
the mutation stays `started` once deletion is proven, and `unknown` when the
child's other effects cannot be verified. `backup_ref` and `backup_omissions`
accompany the failure.

Recovery Git commands use the maximum removal probe budget. An injected
delay reproduced a second timeout when recovery shared the default 15-second
removal budget. The original incident's cause remains unknown (#5591).

Only recovery’s recursive `git ls-tree` listing allows 32 MiB of stdout
and combined output. Other recovery and removal probes retain their 8 MiB
limits. Stderr remains limited to 1 MiB. Recovery rejects an oversized
listing or an unterminated record before restoring any listed files.

After a failed restore, the in-place hint requires intact registration,
matching directory identities, a target that resolves to the expected Git
directory and no backup omissions. It loads the snapshot or recorded HEAD
into a temporary index and passes only missing paths to `git checkout-index`
without force. Verify the files before retrying removal. If those checks
fail or recovery is partial, inspect registration from the main checkout
with `git worktree list --porcelain` and review the pointer and omissions.

The transaction retains the shared lifecycle lock through snapshot and deletion.
Launchers and removers must use the same physical checkout namespace:
`AGENT_RUNTIME_CHECKOUT_LEASE_STATE_HOME`, then
`AGENT_RUNTIME_STATE_HOME/checkout-leases`, then
`XDG_STATE_HOME/agent-runtime-kit/checkout-leases`, then the corresponding
`HOME/.local/state` default. Session inventory uses `AGENT_SESSION_STATE_DIR`
or the ordinary agent-session state default. Inventory binding mismatch is a
warning; it does not rebind the persistent inventory. Unknown or unavailable
lease/registry state also warns. Existing readable collision evidence still
blocks in every coordination mode. Stable lock files are never unlinked to
bypass exclusion. Install matching lifecycle-aware launchers and removers.

### Conditional removal

For cleanup based on a previous HEAD sample, pass any combination of these options:

- `--expect-head <oid>` requires the full HEAD object ID sampled by the caller.
- `--require-clean` requires no staged or unstaged changes, non-ignored untracked
  files, or in-progress Git operation. An index that can hide changes, such as
  one with assume-unchanged or skip-worktree entries, cannot prove cleanliness.
- `--ancestor-of <ref>` requires HEAD to be an ancestor of a commit selected by
  an exact, fully qualified local ref, such as `refs/heads/main` or
  `refs/remotes/origin/main`. Equality satisfies ancestry. The check uses locally
  available objects and genuine commit parents. It disables lazy fetch and
  ignores replacement objects and grafts. Cached refs reflect the last local
  update, and shallow or incomplete history can prevent proof.

```sh
git-cli worktree remove "$target" --expect-head "$sampled_head" \
  --require-clean --ancestor-of refs/heads/main --format json
```

The removal transaction checks eligibility after inventory and before it writes a
backup or releases the caller's lease. It requires both the lifecycle and
checkout fences and holds them through removal. A refusal has a nonzero exit
status and `error.details.phase = "fence"` with
`error.details.worktree_mutation = "none"`. The conditional refusal codes are
`removal-head-mismatch`, `removal-dirty`, `removal-ref-unavailable`,
`removal-not-ancestor`, and `removal-proof-unavailable`. Existing holder,
Git-lock and target-identity checks also apply. Ordinary removal continues to
preserve discardable work through the backup path below.

Batch callers invoke removal once per target with that target's expected HEAD
and inspect each result. The fences coordinate tools that share the same
lifecycle and checkout locks. They cannot serialize arbitrary editors, direct
Git commands, or updates to shared refs. The proof uses the selected ref tip
observed during the check. Keep other writers idle through removal.

### Automatic preservation and restore

Dirty tracked files, non-ignored untracked files, Git operation state, or HEAD
unreachable from any local branch, tag, or cached remote ref trigger a snapshot.
If none fires, a clean, reachable worktree is removed without a snapshot or a
record; nothing — ignored files included — is listed, because there is no
record to list them in.

Reachability is first probed with cheap `merge-base --is-ancestor` checks
against the target branch, the cached origin default, and the branch upstream;
the full `for-each-ref --contains` scan is the fallback, and a fallback that
exceeds the bounded probe fails with `removal-backup-failed` and reason
`reachability-timeout`.

A temporary index builds a working-tree commit with parent HEAD; the real index
is unchanged. Its JSON commit message records the original path, branch, HEAD,
operation markers, UTC time, any acknowledged omissions, and the ignored-file
aggregate (count and total bytes) with a bounded ignored-path listing. The
commit is anchored in `refs/worktree-backup/<slug>/<UTC-timestamp>` in the
common repository. The local branch stays intact. Ignored untracked content is
never preserved; it is only listed by name and size, bounded so the record
stays readable through the bounded probes. Snapshots describe the working tree;
staging distinctions and Git operation control files are not replayed. Any
recorded gitlink fails closed with `removal-backup-failed`: a submodule's Git
directory lives under the target and removal deletes it, so refs existing only
inside it would be lost even when the parent records nothing unique.

Configuration is ordinary repository Git configuration:

| Key | Default | Behavior |
| --- | --- | --- |
| `worktree.backupMaxBytes` | `52428800` (50 MiB) | Total unique-content bytes (tracked modifications plus untracked non-ignored regular files/symlinks) in a snapshot; largest paths are omitted first until under the cap. Ignored files are listed in the record but never counted toward the cap |
| `worktree.backupRetention` | `30d` | Expiry age (`30d`, `1h`, `60s`, etc.); `keep` disables expiry |

The cap applies only to unique content: tracked modifications and untracked
non-ignored files. Ignored files are regenerable, so they are listed by name and
size in the removal record without acknowledgment and never trigger a refusal.
The ignored inventory itself is best-effort: a probe overflow, timeout, or Git
failure degrades to a warning and an empty listing that the record marks
unavailable, so it never reads as "no ignored files", and non-UTF-8 names
render lossily. The enumerated listing is bounded; a truncated record states that the
list is truncated and always carries the full aggregate count and bytes. The
unique-content path stays fail-closed.

An over-cap backup of unique content refuses with
`removal-backup-acknowledgment-required` and
lists paths/sizes before any deletion. Review the omissions and explicitly pass
`--acknowledge-backup-omissions` to permit their loss. An omitted tracked edit
restores the file's HEAD content; an omitted untracked file is absent on restore.
Snapshot failures retain the target as `removal-backup-failed`, with bounded
reason details that do not copy arbitrary subprocess diagnostics.
Invalid cap configuration uses the default;
invalid retention keeps backups with a warning. No expiry runs inside removal.

The JSON removal receipt includes `repo_root` (the resolved owning
repository), `removed_path`, `removed_branch`,
`removed_head`, `pruned`, `backup_ref` (or null), `backup_reasons`,
`backup_retention`, `backup_bytes`, `backup_max_bytes`, `backup_omitted_bytes`,
`backup_omissions` (path/bytes), `backup_ignored_files` (bounded path/bytes
listing), `backup_ignored_bytes`, `backup_ignored_file_count`,
`backup_ignored_files_truncated`, `warnings`, and informational `delivered`.
`delivered` only tests ancestry against the cached `refs/remotes/origin/HEAD`
default branch. It is false when that local default is unavailable; no remote
probe, fetch, or provider call occurs. The retained `delivery_proof` field is null
when undelivered; otherwise its `basis` is `cached-origin-default-ancestry`,
with `default_branch` and `default_head`. This is local informational evidence.

Snapshot commits use the repository identity policy for the logical `commit`
operation, including its selected principal and command-local signing key. No
Git configuration is changed. Without an active policy selection, Git uses its
configured signing identity. A signing failure retains the target and index;
`details.signing_fingerprint` reports a configured full OpenPGP fingerprint
(or null for other key selectors). The refusal suggests
`FORGE_IDENTITY_PRINCIPAL=<principal> git-cli worktree remove <target>` with a
configured identity policy, and `forge-cli identity doctor --operation commit`
to inspect selection and secret-key availability. Session-bound policies require
a matching session principal. Signing failures never retry unsigned.

List backups and their sizes with `git-cli worktree backup list --format json`
(or list raw refs with `git for-each-ref refs/worktree-backup`). Restore by full ref:

```sh
git-cli worktree restore refs/worktree-backup/<slug>/<UTC-timestamp> --format json
```

`restore` recreates the recorded path (or `--path`) on the recorded branch if it
still points at the snapshot parent, otherwise detached at that parent. It
replays the snapshot tree with the real index at the parent: saved modifications
are uncommitted and new files are untracked. Existing paths are refused; a branch
already checked out elsewhere must be freed before restoring on that branch.
The backup ref is retained. Omitted/ignored files are not recovered.

Preview expiry with `git-cli worktree backup prune --dry-run --format json`.
The owning command `git-cli worktree backup prune --format json` expires
eligible refs according to `--older-than <dur>` or `worktree.backupRetention` and logs pending/result
records to the common Git directory's `logs/worktree-backup-expiry.jsonl` before
and after compare-and-delete. Unknown backup metadata is retained with a warning;
a missing/busy log retains candidates. Ref deletion is not a Git object prune.
Schedule this command through normal repository maintenance if automatic expiry
is desired; it is not a background daemon. Retention `keep` preserves all refs.

`go` resolves a single worktree (in priority order: exact branch name, explicit
worktree path, managed slug, then worktree directory basename) and prints its
path so the caller can `cd` into it. `--shell` prints an evaluable
`cd -- <path>` command instead of the bare path, mirroring `utils root --shell`;
the committed `gxwcd` shell helper wraps it and adds worktree-name completion.

## Build Directory

Compiler output for a managed worktree belongs to the `build` class of the agent
write-location contract
([agent-runtime-kit `core/policies/write-locations.md`](https://github.com/sympoies/agent-runtime-kit/blob/main/core/policies/write-locations.md),
tracking [agent-runtime-kit#302](https://github.com/sympoies/agent-runtime-kit/issues/302)):
it is never written under `out/` and is deleted with its worktree.

The build directory is `${AGENT_HOME}/build/<repo-key>/<slug>`, using the same
`<repo-key>` and `<slug>` as the worktree path so equal slugs in different
repositories never share one directory. It is not created eagerly; cargo creates
it on first build.

`git-cli` cannot export into the caller's shell, so it records the path for
wrappers and CI scripts instead:

- `worktree add` JSON carries `build_dir` and `build_env`
  (`export CARGO_TARGET_DIR='<build_dir>'`); text output prints both.
- `worktree go <target> --build` prints the build directory; with `--shell` it
  prints the evaluable export, e.g. `eval "$(git-cli worktree go <slug> --build --shell)"`.
  JSON `go` output carries `build_dir` and `build_env`, both null for a worktree
  that is not managed. `go --build` on an unmanaged worktree is a data error.
- `worktree remove` deletes the build directory after the worktree is removed
  and reports `build_dir` (null for an unmanaged target) and `build_dir_removed`.
  A symlinked build directory is unlinked, never followed. A reclaim failure is a
  warning, because the worktree itself is already gone.

## Upstream Tracking

Plain `add` creates the branch with `--no-track`. The default base ref is the cached
remote default branch (`origin/main`), and Git's `branch.autoSetupMerge` default
would otherwise record *that* as the new branch's upstream — leaving
`branch.<new>.merge = refs/heads/main`. Every consumer that reads `@{upstream}`
to find the branch head would then resolve the default branch instead, which is
how `forge-cli pr deliver` came to report an already-pushed head as unpushed.

A new branch has no upstream. Opening an existing branch preserves its
upstream, including the absence of one. On publication, `git-cli push`
targets the remote branch of the same name and sets it as the upstream.
See [git-cli remote surfaces](git-cli-remote-surfaces.md).

## Primary Worktree Resolution

The managed layout — `<repo-key>`, the managed/external classification, and
slug-based `add`/`remove`/`go` resolution — is anchored to the repository's
*primary* worktree, resolved as the first entry of `git worktree list`. This is
independent of the worktree the command is invoked from, so `git-cli worktree`
behaves identically from the primary checkout or from inside any linked
worktree. (`git rev-parse --show-toplevel` would otherwise return the current
linked worktree and make the managed namespace diverge.)

## JSON Contract

Every command accepts `--format text|json`. JSON output uses the shared
workspace envelope:

- `cli.git-cli.worktree.add.v1`
- `cli.git-cli.worktree.list.v1`
- `cli.git-cli.worktree.remove.v1`
- `cli.git-cli.worktree.restore.v1`
- `cli.git-cli.worktree.backup.list.v1`
- `cli.git-cli.worktree.backup.prune.v1`
- `cli.git-cli.worktree.prune.v1`
- `cli.git-cli.worktree.go.v1`

Both add modes return the same fields. With `--existing`, `base_ref` records
the supplied expectation. `branch-head-mismatch` reports `expected` and
`actual` in `error.details`. A post-checkout mismatch also includes `path`.

Error responses use stable `error.code` values such as `branch-exists`,
`worktree-path-exists`, `worktree-not-found`, `refuse-primary-worktree`,
`removal-unmanaged`, the collision codes above, `removal-target-changed`,
`removal-backup-failed`, `removal-remove-incomplete`, and
`removal-backup-acknowledgment-required`.

`git-cli worktree` and `git-cli branch cleanup --remove-worktrees` share the
managed removal transaction, including backup and collision checks. Batch
cleanup leaves the branch when removal fails and prints backup receipts on
success; its separately confirmed branch deletion still follows branch cleanup
policy. Agent hooks may require the sole explicit `worktree remove --safe`
command on mixed installations; use separate branch cleanup after removal.
