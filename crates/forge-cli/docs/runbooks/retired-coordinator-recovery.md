# Recovering a retired review coordinator

When the current coordinator is still running, use
[`transfer-coordinator`](../specs/forge-review-state-v1.md#live-coordinator-transfer)
to preserve the active review. If the successor later stops, apply the retirement
rules below to the effective coordinator shown by `inspect`.

A supervisor may take ownership only after the session authority proves that
the recorded coordinator is stopped or deleted and its last terminal activity
is older than the repository policy threshold. A missing or unreachable session
is not retirement proof. Recovery preserves findings and revokes the old review
interval; it does not grant a review verdict.

## Configure a supervisor

Commit policy to the provider base branch:

```toml
[review_handoff]
supervisors = ["role:steward"]
stale_after = "2h"
```

Run `forge-cli config check` before committing. It reads the checkout offline.
Check that the file was found. A missing file or unknown key alone returns 0.
Exit 65 means a value is invalid or the file could not be read or parsed.

For a supervisor warning, count from zero in the original array. The warning
gives the prefix and byte length or identifies a non-string. Correct the
entry and run the check again. **Valid entries take effect even beside a
malformed one.** Review them all before landing the policy.

If recovery refuses, check the file at the provider base. An empty or absent
list needs a supervisor. Invalid selectors mean the value is not an array or
every entry is malformed. If recovery lists ignored indexes, verify the
remaining entries match the acting digest or attested role exactly.
An invalid `stale_after` still blocks recovery.

The trusted operator launcher must start each supervisor with a forge initiator,
its role, and explicit `--attest-role`. The authenticated broker binding then
carries `attested_role`. The role selector survives replacement sessions, but
each session needs its own attestation. Existing sessions cannot gain one by
changing metadata, restarting a runtime, or asserting a role in the environment.
An ordinary `--role steward` or board role is insufficient; managed children
cannot inherit or self-assign operator provenance.

The authority boundary is agent-session's trusted launcher under the same OS
user. It does not isolate arbitrary code that can impersonate that launcher or
modify its private registry. A same-user process deliberately leaving its managed
environment or replacing the broker executable is outside this guarantee.
Keep launcher provisioning under operator control.

A policy may instead list exact `sha256:` session digests. Those entries need
no migration and require no role binding. Mixed policies prefer an exact digest
match. Neither global configuration nor changes on the PR head authorize a
supervisor. The actor must differ from the recorded coordinator and reviewer.

## Inspect and recover

Read the PR's current head/base and `pr review-handoff inspect` state. Fetch the
selected remote's base branch. Its cached tip must match the provider base, or
the provider base must be the merge-base of that tip and the locally available
PR head. Retain the current ledger tip, then run:

```bash
forge-cli pr review-handoff recover "$PR" \
  --reason coordinator-retired \
  --base-sha "$BASE_SHA" \
  --expected-head "$HEAD_SHA" \
  --expected-state "$TIP_DIGEST" \
  --dry-run
```

The fresh complete session board must prove all matching coordinator rows
terminal on one available source. When the ordinary board exceeds 1024 rows,
the CLI reads a complete view for each listed machine and then reads the
complete live board across all machines. It carries forward authenticated
retained rows from the initial read. A live session with the recorded
coordinator's ID on any machine vetoes recovery.

A stale view can be refreshed by retrying. If a machine view or the live view
still exceeds 1024 rows, contact the session-board operator about the query
scope. A missing coordinator row only permits recovery with an explicit
`--board-row-aged-out` attestation and a fresh, available source.

Role policy additionally authenticates the acting session's broker capability
and current incarnation. An unattested or wrong role, stale binding, or
incomplete retirement proof refuses recovery.

After a successful preview, repeat with the same selectors and without
`--dry-run`. The CLI rechecks provider scope, ledger ownership, retirement proof,
and role attestation before append. The ledger retains the acting session digest,
retirement evidence, attested role, and digest of the full authenticated binding;
raw session IDs and machine names remain private. Assign a new review interval
normally after recovery and obtain a fresh reviewer-owned observation.

See the [handoff contract](../specs/forge-review-state-v1.md) for refusal codes,
source ambiguity, generation fencing, and concurrent writer handling.
