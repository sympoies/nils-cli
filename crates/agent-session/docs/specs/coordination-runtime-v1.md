# Coordination runtime and recovery v1

Part of [Session Coordination V1](session-coordination-v1.md). Its scope and shared rules also apply here.

## Managed launch and broker boundary

Start, run, resume, provider-import, and HTTP create follow one transaction:

1. reserve the session record and hold its lifecycle lock;
2. create the tmux pane in a held state that cannot exec the agent;
3. persist and read back the exact tmux/runtime identity;
4. start the runtime-owned heartbeat sidecar before the held gate;
5. create the private per-incarnation capability under the registry lock; the
   hidden sidecar command requires that credential as launch authority and
   waits at most 2 seconds for exact identity-bound readiness;
6. only then release the held pane to exec the agent.

Failure at any boundary revokes credentials, stops the broker, terminates only the exact held runtime,
and preserves bounded startup diagnostics. Launcher exit does not stop an established broker. Resume
creates a replacement incarnation and capability. Broker loss blocks new coordination operations. `broker
adopt` requires an unchanged, live, exactly matched runtime and never trusts a PID or pane name alone.
Recovery first persists a non-ready `recovering` state; the sidecar may heartbeat while fenced, but
readiness, operation reconciliation, and the idempotency receipt become visible only in one final
registry commit.

Runtime uncertainty moves the broker to `degraded` without releasing claims or operations; only positive
stopped-runtime evidence may revoke them. On Linux, that evidence includes a valid persisted
PID-namespace identity whose boot ID differs from the current boot: processes from that namespace cannot
survive the reboot. A missing namespace identity or a same-boot namespace mismatch remains unverified and
fails closed. On macOS, newly launched and exactly captured tmux runtime identities persist the canonical
kernel `kern.bootsessionuuid`.

The additive UUID is retained in broker runtime evidence but excluded from the existing identity digest
so a rollback preserves broker and lease comparisons. A valid different boot UUID is positive
stopped-runtime evidence even if numeric PID or tmux IDs have been reused. Same-boot or missing boot
evidence does not upgrade process-group absence into coordination authority. Older records retain their
conservative behavior; no migration invents a boot identity for an absent runtime. Natural target exit
immediately removes its incarnation-specific capability; a replacement uses a different path, so a stale
runtime can never read the new credential.

Delete also releases terminal coordination state before session removal is reported complete.

The optional HTTP server is not the heartbeat owner and is not required for
coordination after launch.

The sidecar re-checks its authorization on every beat through a read-only
registry observation that runs no maintenance and never rewrites the registry.
It exits only when that check proves revocation: a missing capability, or a
broker entry for another incarnation, generation, capability, or non-live
state. When the registry cannot be read, for example because the lock stays busy
past its timeout, the sidecar skips that beat and retries on the next one
instead of exiting.

Full registry maintenance prunes a `stopped`, capability-less broker entry once
its stop is at least 24 hours old, no active claim or operation names its
incarnation, and its session record no longer exists.

Broker recovery is an authenticated owner mutation, not an operator-only
repair. The canonical HTTP routes are
`POST /sessions/{id}/broker/{adopt,reconcile}/v2`; they require both the server
bearer and `X-Agent-Session-Capability` for the exact persisted session
incarnation. The proof remains in the request body. The `/v1` POST routes are
retained only as transition aliases for the same strong authorization contract;
starting with 1.25.11, bearer-only callers fail with
`coordination-unauthorized` before registry mutation. Callers migrate by
supplying the capability header and selecting `/v2`; a copied capability from
another session or a replaced incarnation is rejected. This security boundary
does not require a fresh heartbeat, because stale or absent heartbeat evidence
is the state recovery repairs.

### Exact running owner after capability loss

Inside the affected managed runtime, run:

```bash
agent-session work-context set --if-absent --repository example/repository --format json
```

This existing recovery command can run through the enforce-mode hook without a
mutation lease. It grants no general shell authority. Runtime status and
operation admission still require a valid capability. `set` without
`--if-absent`, broker adoption and HTTP recovery do not mint owner credentials.

Recovery requires the exported session and launch selectors to match the current
persisted runtime and the capability selector to name its exact canonical file.
These selectors alone are not proof: on Linux the requesting process must be a
kernel-observed descendant of the persisted pane, with the same pane birth time,
boot identity and PID namespace. The parent walk is bounded and the proof is
rechecked under the session and registry locks. A stale runtime or unrelated
session cannot recover by selecting another owner's id or path.

An absent canonical capability may be reissued only for the matching ready or
recovering broker, generation and runtime identity. Its claim and operations are
preserved. Wrong, unreadable, non-private, linked or otherwise unsafe existing
capability files are refused and never overwritten.

A split replacement may rebind the same session's earlier broker and its sole
active claim only after proving that predecessor stopped, its heartbeat stale,
and every operation terminal. Rebinding increments the claim revision and changes
its incarnation while preserving its id, scope and expiry; unread mailbox state
uses the existing verified-resume transfer. Live or unknown predecessors,
competing claims, revoked brokers and unresolved operations remain refused.

The fresh private capability and broker binding are persisted in `recovering`
state before the exact current heartbeat owner is started or reused. The retained
heartbeat is removed after capability publication; success requires a fresh
post-restoration heartbeat before the broker returns to `ready`. If the heartbeat
owner is unavailable, `owner-recovery-heartbeat-unavailable` is retryable and
ordinary capability operations remain fenced. Retry the same command with the
matching restored capability; partial restoration does not require deleting it.
Each attempted recovery records its outcome as
`owner-capability-reissue` or `owner-capability-rebind` in the bounded existing
`logs <id> --lifecycle` diagnostics, including time and runtime generation, without
capability bytes. Refusals return fixed `owner-recovery-*` reason codes.

This proof path is currently Linux-only. macOS and other platforms, or Linux
records without exact pane birth or namespace evidence, remain refused rather
than reconstructing authority from mutable selectors. A trusted controller must
re-provision those runtimes. A missing or incorrect exported capability selector
also requires the trusted launcher to restore its environment. Synthetic recovery
coverage does not establish natural provider compaction behavior or acceptance
of an installed shared runtime.

### Operator recovery after an external runtime stop

If a runtime was stopped outside `agent-session` and ordinary `resume` refuses
its retained broker, use the local owner-only `broker retire-stopped` command.
This route retires the old broker; it does not launch a runtime or change the
provider conversation. Ordinary broker liveness proofs remain conservative.
There is no HTTP route and no runtime capability can authorize this operation.

1. Inspect `agent-session show SESSION --format json` and
   `agent-session broker status --session SESSION --format json`. Copy the exact
   persisted `runtime.launch_id` and `runtime.generation`; never guess a tuple.
2. Preview with those selectors and one stable request key:

   ```sh
   agent-session broker retire-stopped --session SESSION \
     --incarnation LAUNCH_ID --generation GENERATION \
     --idempotency-key REQUEST_KEY --dry-run --format json
   ```

3. Read every `proofs` row. Apply only when `eligible` is true, using the same
   command with `--apply` instead of `--dry-run`. Then run
   `agent-session resume SESSION --format json` to launch the next generation
   of the retained conversation.

The stable result schema is `agent-session.broker-retirement.v1`. Preview is
the default, holds the same session lifecycle lock as resume followed by an
observational coordination lock, and does not run registry maintenance or
change registry/session bytes. It reports every proof as `{step, passed}`,
including the selected `stale_after_seconds`. `--stale-after SECONDS` explicitly
sets the heartbeat threshold (default 600, allowed 60–86400); elapsed time alone
never proves a runtime stopped. Preview attempts are recorded in the private
lifecycle journal.

Apply requires exact matching session and broker incarnation/generation and
persisted runtime identity, current boot evidence, stale heartbeat evidence,
absent exact managed tmux name and
recorded numeric target, absent pane process, and positive absence of every recorded process boundary. On Linux this
requires the same PID namespace and complete process inspection; on macOS it
requires the same kernel boot UUID, signal-zero absence and a bounded complete
process-group snapshot. Missing, malformed, permission-denied, live, or reused
evidence refuses retirement. Prior runtime boundaries must also be absent.
Unresolved operations (including expired `reconcile_pending` leases) and an
in-flight notification submission refuse apply; resolve them through their
owning workflow.

The registry `heartbeat_epoch` selects the evidence for `heartbeat-stale`. A
normal start registers `0`, and later heartbeats update only the private
heartbeat file. For `0`, the age of that file decides: it must exist, be
trusted, name the exact incarnation, and be at least `--stale-after` seconds
old. A missing, malformed, untrusted, future-dated or other-incarnation file
refuses. For a non-zero value, the registry value must be that old, and the
file must be equally old or absent.

Apply repeats kernel, tmux and heartbeat probes immediately before saving.
One atomic registry replacement sets the broker to `stopped`, revokes its
authentication digest, releases its active claims, removes advisory
state, and stores the idempotent receipt. The session and provider-resume
identity remain intact. Private capability, heartbeat and checkpoint removal
then completes under both locks. `coordination-retirement-cleanup-pending`
means revocation is committed: replay exactly the same selectors, threshold and
request key to finish cleanup. A successful replay returns the original receipt
without a second retirement. Receipts use the existing bounded 24-hour registry
retention; a different request with a reused key or a replacement generation
fails closed. Keep the returned receipt as operator evidence.

### Operation diagnostics and reconciliation

Every Console start success and operational failure includes a canonical time-bearing UUIDv7
`operation_id`. Supply `--operation-id UUID` before submitting when the caller
must recover even if its own CLI response is lost. The CLI and relay daemon use
the same identifier; the daemon also sends it as the
`X-Agent-Session-Operation-Id` HTTP header to the aggregator. This header is
correlation metadata. The relay sets `session.request_id` to the same
UUIDv7 on each session or service creation. Forward that field intact to
the destination for [lifecycle enforcement](lifecycle-decisions-v1.md#native-writes).
A reconciliation uses the existing receipt without a second create.

`diagnostics.coordination_lock_wait_ms` measures time spent acquiring
coordination file locks in the CLI and relay daemon, including timed-out
acquisitions. `diagnostics.command_elapsed_ms` measures the CLI command from
request preparation through its result, including network and launch latency.
Both are integer milliseconds from monotonic clocks. Lock wait is a component
of elapsed time, not an additional duration. They do not claim to measure locks
inside the aggregator or target daemon. Text errors include the identifier,
these timings, and the reconciliation command in a hint.

Use `agent-session start --via-console --operation-id UUID --reconcile --format
json` to inspect a prior operation. This performs no create request. The
private daemon receipt is bound to the authenticated caller incarnation and
request fingerprint. Repeating the original submission with the same UUID
also reconciles; changed arguments return `console-start-operation-conflict`.
Older callers that omit the UUID still receive a generated identifier.

For [Console-attested starts](console-attested-create-v1.md#operation-and-replay),
an explicit reconcile reads the local receipt. A verified refusal on the first
attempt, recorded before another dispatch attempt starts, is returned with its
original status and code on reconcile or exact resubmission. If the result is
ambiguous, an exact resubmission rechecks relay capability and sends the same
operation ID and launch inputs. The relay's receipt and destination-ID fence prevent a
second launch. The origin reports a created session only after verifying the
requested ID and attested steward context.

How a caller reacts to each outcome of `start --via-console`:

| Outcome | Signal | Caller action |
| --- | --- | --- |
| Started | exit 0, `session.id` | Use the session. |
| `created` (replay) | `reconciliation.state: created` | Adopt `session.id`; do not start again. |
| `created_with_errors` | exit 20, `details.created_session_id`, `details.outcome` | Adopt or delete that session, then repair the failed step; never retry with a fresh operation ID. |
| `start_failed` | `failure.code: start-failed` | Follow `next_action`; retry only when `safe_to_retry` is true. |
| `not_created` | any other failure with `safe_to_retry: true` | Repair the cause, then retry with a fresh operation ID. |
| `ambiguous` | `safe_to_retry: false`, no session ID | Reconcile and inspect Console before any retry. |

- `reconciliation.state: created` reports the recorded existing session ID,
  including a child created before registration or response delivery failed.
  It does not launch, resume, or reattach the child, and does not assert the
  child is still running. `safe_to_retry` remains false.
- `created_with_errors` is `created` for an operation whose start also failed after
  the session existed (for example a refused account step). The start command exits
  20; the error keeps the failed step's own code and adds `details.outcome` and the
  same `session.id` as `details.created_session_id`. A reconciliation result adds
  `reconciliation.failure_code`. `safe_to_retry` remains false.
- `start_failed` records a definite provider startup failure, retaining the
  addressable failed attempt under `session.id`. `failure` includes code
  `start-failed`, a recognized startup `reason`, nullable numeric
  `provider_exit_code`, `cleanup`, `retryable`, `safe_to_retry`, `next_action`,
  and `recovery`. A fresh operation is safe only when cleanup is completed and
  the provider exit was observed before readiness. Trust/sign-in/setup prompts
  require configuration first; incomplete cleanup remains unsafe. Replaying or
  reconciling this operation returns that metadata without another create or
  board scan, including after daemon restart. The initial error may include a
  bounded redacted stderr tail, but durable receipts and replay results never
  retain diagnostic text.
- `not_created` records a definite pre-create refusal; `safe_to_retry: true`
  permits a new operation after the reported cause is repaired.
- `ambiguous` means the daemon cannot confirm the upstream outcome. A single
  board read, bounded to five seconds and one MiB, reports up to 64 existing
  candidate IDs on the target machine for the parent identity triple
  (`machine`, `session_id`, `session_created_at`), which is the public board
  projection. Audit-only parent incarnations are absent there. Root starts
  report root candidates instead. Candidates are inspection aids, not
  evidence that a particular child belongs to this operation. An unavailable
  or empty board never establishes absence or permits another create;
  `safe_to_retry` remains false. The `candidate_scan` field distinguishes an
  observed board from an unavailable read.

Receipts survive daemon restart and retain only request fingerprints, a digest
of the launch-env request, and bounded session metadata, never prompts, launch
environment values, or transcripts. Receipts are reserved under a short
coordination lock before the network call. No coordination lock spans network I/O.

For a nonempty launch environment, replay and reconciliation of a created
session include top-level `launch_env_digest`, the hex SHA-256 of the requested
switches encoded as compact JSON with sorted keys. The daemon records
`launch-env-unconfirmed` if the created session omits or changes those switches.
An exact retry repeats that failure with exit 20. A changed request conflicts
at the request fingerprint check. On a recorded success, a missing or different
digest also produces `console-start-operation-conflict`.

Unknown UUIDv7 IDs must
be at most seven days old and no more than one minute ahead of the daemon's
clock. At or above 1024 receipts the store prunes the oldest receipts in
batches of up to 256, including recent ambiguous outcomes when necessary.
Admission repeats bounded maintenance batches until a slot is available.

A durable timestamp watermark is
advanced before deletion: unknown IDs at or below it return
`console-start-operation-expired` and can never create another child. Existing
retained receipts can still be reconciled. Thus retention can shorten the
reconciliation window under sustained volume without permitting a duplicate.

Late completion writes take the same short store lock as pruning. If pruning
already published its watermark and removed a reservation, completion reports
the created child without recreating the receipt or consuming a reclaimed slot.

Capacity pressure can expire ambiguous reconciliation evidence; its persisted
watermark still prevents any evicted operation from being submitted again.
Definite typed pre-create refusals are terminal
`not_created` outcomes. Unknown receipts or another caller incarnation return
`console-start-operation-not-found` on an explicit reconciliation only while
the ID remains within the admission window and above the expiry watermark.
Missing aged or evicted IDs return `console-start-operation-expired` with the
same inspect-Console guidance as replay; neither check calls upstream. Reconciliation uses
HTTP 201 and the existing Console start schema with the additive
`reconciliation` object; ambiguous results omit `session`.
