# git-cli Remote Surfaces

## Ownership

This is a crate-local specification for `git-cli push`,
`git-cli sync-default`, `git-cli sync-branch`, and `git-cli transport`.

## Why These Exist

Agent policy assigns an owner to every Git mutation an agent performs: commits
go through `semantic-commit`, worktrees through `git-cli worktree`, PR/MR
records and merges through `forge-cli pr`, and default-branch delivery through
`semantic-commit default-branch` / `forge-cli repo push-default`.

Three mutations had no owner:

- publishing a feature branch, and
- advancing the local default branch to a commit already on its remote, and
- advancing a checked-out persistent integration branch to its published head.

Both had to fall back to raw `git`, which the delivery guard is built to
distrust because a raw invocation cannot prove what it will touch. These two
commands close that gap by making the safe cases provable rather than inferred.

## `git-cli push`

```text
git-cli push [--remote <name>] [--bootstrap]
             [--force-with-lease[=<ref>:<expected-sha>]]
             [--dry-run] [--format text|json]
```

Publishes the checked-out branch to the same-named branch on `<remote>`
(default `origin`).

The push always uses the fully qualified refspec
`refs/heads/<branch>:refs/heads/<branch>`. That is the point of the command: it
removes every input that makes a bare `git push` unclassifiable — `push.default`,
`remote.pushDefault`, configured push refspecs, and upstream inference all stop
affecting the destination. The only way the command could reach the default
branch is by being *on* it, which it refuses.

It adds `--set-upstream` whenever the configured upstream is not already this
branch's own ref on this remote. That covers first publish for a branch created
by `git-cli worktree add --no-track`, and it repairs a branch created before
that flag existed, which carries the *default* branch as its upstream. Checking
only for the presence of an upstream would leave exactly the broken case
unrepaired.

After a successful push, the upstream must resolve to a remote-tracking ref.
For a single-branch clone whose fetch refspec excludes the published branch,
the command adds an exact fetch mapping for that branch and fetches that ref
without tags. Existing mappings remain intact; no wildcard mapping is added.
Repeated pushes reuse the mapping, and dry runs leave fetch configuration and
refs untouched. If tracking setup fails after publication, the command returns
`push-tracking-failed` and states that the branch was already pushed.

Refusals:

| `error.code` | Condition |
| --- | --- |
| `detached-head` | HEAD is not attached to a branch |
| `default-branch-unresolved` | `refs/remotes/<remote>/HEAD` is not cached |
| `refuse-default-branch` | the checked-out branch is the remote's default branch |
| `remote-has-no-branches` | the remote advertises no refs, so `--bootstrap` is the route |
| `bootstrap-remote-not-empty` | `--bootstrap` was passed but the remote already has refs |
| `bootstrap-conflicting-flag` | `--bootstrap` was combined with `--force-with-lease` |
| `lease-missing-expected` | `--force-with-lease=<ref>` was passed without the `:<expected-sha>` part |
| `lease-ref-invalid` | the explicit lease's `<ref>` is empty |
| `lease-sha-invalid` | the expected value is not a full 40- or 64-character hex object id |
| `lease-conflicting-flag` | both lease forms were passed, or the same form twice |
| `lease-ref-mismatch` | the explicit lease's `<ref>` does not name the checked-out branch |
| `lease-expected-mismatch` | Git rejected the explicit lease and the remote was read to hold a different value |
| `remote-unreadable` | `--bootstrap` could not list the remote's refs, so emptiness is unproven |
| `unknown-remote` | `<remote>` is not configured |

The cached remote head is the only admissible source for the default branch.
A caller-supplied `--expect-default` was accepted here once, for the offline case
where the head is not cached, guarded by a list of conventional default names.
That guard only ever stopped the honest caller: `--expect-default main` was
refused as unverifiable while `--expect-default trunk` cleared the very same
push, and the caller chose the name. It has been removed rather than hardened,
because a longer list of names cannot fix an assertion the caller controls.

Nothing is lost. An empty remote is `--bootstrap`, and a populated one always has
a HEAD for `git remote set-head <remote> --auto` to read, so every case the
escape hatch covered is now either verifiable or explicitly governed.

Pushing the default branch is a delivery decision, not a publish step, so
`refuse-default-branch` points at `forge-cli repo push-default` rather than
offering a flag.

### `--bootstrap`

A remote that advertises no refs has no default branch, so publishing its first
branch cannot move one. That is the single case none of the rules above can
satisfy: there is nothing to cache, `git remote set-head <remote> --auto` fails
because the remote has no HEAD to read, and `forge-cli repo push-default` needs
an expected base that does not exist. Before `--bootstrap` a newly created
repository could not receive its first branch through any governed surface.

The safety argument is the emptiness, and it is checked against the remote with
`git ls-remote`, never inferred from local state — a fresh clone has no
remote-tracking refs either. Emptiness that cannot be established is
`remote-unreadable`, not an assumption.

The check and the push are two round trips, and a plain push would not close the
gap between them: if the remote gained this branch in between, a plain push
*fast-forwards* it rather than refusing, which is exactly the default-branch
write this command must never make. The push therefore carries
`--force-with-lease=refs/heads/<branch>:` — an empty expected value, which Git
admits only when the ref does not exist. It can create and can never overwrite,
so the operation stays create-only even under a concurrent writer, and `forced`
stays `false` in the result because nothing was overwritten.

A bootstrap publish only ever creates a ref, so a caller-supplied
`--force-with-lease` is a contradiction and is refused alongside it rather than
ignored. `default_branch` is `null` in the result, and `bootstrapped` is `true`.

When the ordinary path fails only because the remote is empty, the refusal is
`remote-has-no-branches` and names this flag, instead of the generic hint to
cache a remote head that cannot exist yet.

### Explicit lease

`--force-with-lease=<ref>:<expected-sha>` pins the push to one exact remote
value. The bare form compares the remote against the local remote-tracking
ref, and that ref moves whenever a concurrent `git fetch` runs: a reviewer-
gated workflow grants a push "with lease pinned to `<expected-sha>`", but an
implicit lease enforces whatever the tracking ref holds at push time, which is
not necessarily the value that was approved. The explicit form is the same
fence the raw-git wording already uses.

`<ref>` declares the caller's intent only: it must name the checked-out
branch — `<branch>` or `refs/heads/<branch>` — and is refused otherwise
(`lease-ref-mismatch`) before any network call or mutation. It never chooses
the destination: the refspec stays
`refs/heads/<branch>:refs/heads/<branch>`, and Git receives the normalized
`--force-with-lease=refs/heads/<branch>:<sha>` with the lowercase full SHA,
which Git's own compare-and-swap enforces. The command never pre-checks the
lease and never parses Git's rejection prose to decide the lease was stale.

When Git rejects the explicit lease, the command reads the remote once more
and refuses with `lease-expected-mismatch` only when the observed value
really differs. `observed` is the value read after the rejection, not
necessarily the value at rejection time; it is `null` when the ref no longer
exists, and `null` details plus the generic `git-push-failed` when the remote
cannot be read at all. The attribution does not depend on the reason for the
failure: a push refused by a hook, by authentication, or by the network is
reported as `lease-expected-mismatch` when the remote is readable and holds a
value other than the expected one, and as `git-push-failed` when the remote
still holds the expected value or cannot be read. The expected value must be
a full 40- or 64-character hex object id; an abbreviated SHA is ambiguous
locally and may not resolve on the remote.

The result gains `expected_remote_sha`: the normalized SHA for the explicit
form, including on dry runs, and `null` for the bare form and for no lease.
`forced` stays `true` for both lease forms, and the bare form still passes
the literal `--force-with-lease` to Git. The empty expected value (`<ref>:`)
is the bootstrap create-only lease and is refused here as `lease-sha-invalid`;
offering it in this form would need its own design.

## `git-cli sync-default`

```text
git-cli sync-default [--remote <name>] [--no-fetch] [--dry-run]
                     [--format text|json]
```

Fast-forwards the local default branch to its remote-tracking ref. Fetches that
one ref first unless `--no-fetch` or `--dry-run` is passed. A dry run previews
against the already-fetched ref and reports `fetched=false` and the compared ref.
Fetch first for a fresh preview, or run without `--dry-run` to fetch and sync.

The safety argument is that the local ref only ever moves forward onto a commit
that is already published: nothing is authored, no content changes, nothing is
published, and `git reset --hard @{1}` reverses it. Anything else is refused.

Three strategies, selected by where the default branch is checked out:

| `strategy` | Condition | Mechanism |
| --- | --- | --- |
| `noop` | local and remote refs already match | none |
| `merge-ff-only` | the default branch is checked out here | `git merge --ff-only` after a clean-checkout check |
| `update-ref` | no worktree holds the default branch | `git update-ref <ref> <new> <old>`, a compare-and-swap |

`update-ref` is the everyday agent case — working on a topic branch while local
`main` lags — and it moves the ref without touching any working tree.

When `refs/remotes/<remote>/HEAD` is not cached and the command may contact the
remote (neither `--no-fetch` nor `--dry-run`), it first runs `git remote set-head <remote> --auto`.
`git-cli worktree add` does the same for `origin` before it resolves the default
base ref. Both are best effort: an unreachable remote leaves the cache unset.

Refusals:

| `error.code` | Condition |
| --- | --- |
| `not-fast-forward` | the local default branch carries commits the remote does not have |
| `dirty-checkout` | the default branch is checked out here with staged or unstaged changes |
| `default-branch-checked-out-elsewhere` | another worktree holds the default branch |
| `local-default-branch-missing` | the repository has no local default branch |
| `remote-default-branch-missing` | the remote-tracking ref does not resolve |
| `default-branch-unresolved` | `refs/remotes/<remote>/HEAD` is not cached |
| `git-fetch-failed` | the fetch failed; `--no-fetch` syncs against the already-fetched ref |

## `git-cli sync-branch`

```text
git-cli sync-branch [--remote <name>] [--no-fetch] [--dry-run]
                    [--format text|json]
```

Fast-forwards the checked-out non-default branch to the same-named branch on
`<remote>`. The branch must already track exactly `refs/heads/<branch>` on that
remote, so the command cannot infer or redirect the destination. Unless
`--no-fetch` is passed, it fetches only that branch through an explicit
fully-qualified refspec.

The command refuses detached HEAD, the remote default branch, an unknown or
mismatched upstream, divergence, and a dirty checkout. It uses
`git merge --ff-only` for the sole mutation; it never authors, rebases, resets,
pushes, or changes upstream configuration.

## `git-cli transport`

```text
git-cli transport set https|ssh [--remote <name>] [--format text|json]
git-cli transport status [--remote <name>] [--format text|json]
```

The default remote is `origin`. Selection is recorded only in repository-local
`remote.<name>.url`, shared by linked worktrees. `set` preserves the forge host
and repository and writes its canonical HTTPS or SSH URL. `status` reads that
choice without credential probes or network access. Both refuse URL rewrites,
ambiguous URLs, explicit push URLs, and unprovable targets. Neither changes
credentials, global configuration, signing, or identity-policy activation.

With active identity policy, governed HTTPS fetch/push resolves the configured
Git credential helper, verifies the authenticated actor against the selected
profile, and pins that exact credential for transport. The existing SSH-shaped
remote behavior remains profile-selected pinned HTTPS. Without active policy,
the existing passthrough behavior uses the stored remote normally. See the
[operator procedure](../runbooks/governed-https-transport.md).

## JSON Contract

The commands accept `--format text|json` and use the shared workspace envelope:

- `cli.git-cli.push.v1`
- `cli.git-cli.sync-default.v1`
- `cli.git-cli.sync-branch.v1`
- `cli.git-cli.transport.set.v1`
- `cli.git-cli.transport.status.v1`

`push` returns `branch`, `remote`, `remote_branch`, `refspec`, `head`,
`default_branch`, `pushed`, `dry_run`, `created_remote_branch`, `bootstrapped`,
`upstream`, `forced`, and `expected_remote_sha`. `default_branch` is `null`
exactly when `bootstrapped` is `true`. `expected_remote_sha` is always
present: it is `null` for the bare form and for no lease, and the normalized
lowercase expected SHA for `--force-with-lease=<ref>:<expected-sha>`,
including on dry runs.

`sync-default` returns `default_branch`, `remote`, `remote_ref`,
`previous_head`, `new_head`, `strategy`, `already_current`, `fast_forward`,
`dry_run`, and `fetched`.

`sync-branch` returns `branch`, `remote`, `remote_ref`, `previous_head`,
`new_head`, `strategy`, `already_current`, `fast_forward`, `dry_run`, and
`fetched`.

`transport set` and `transport status` return `remote`, `transport` (`https` or
`ssh`), `url`, and `recorded_in` (the repository-local Git configuration key).

For sync commands, `--dry-run` reports the local strategy without moving the
local branch, but still fetches unless `--no-fetch` is supplied. Use both flags
for local-only readback. Push dry-run performs its read-only checks and reports
the proposed publication without pushing.
