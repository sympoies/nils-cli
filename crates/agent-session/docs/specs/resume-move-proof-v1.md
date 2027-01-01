# Cross-host resume proof v1

A move transfers one stopped managed Codex or Claude conversation from host A
to host B. Direct local start uses `agent-session start --agent PROVIDER
--resume THREAD --move-id UUID --account ACCOUNT --cwd CHECKOUT`.
The Console transport refuses move requests. Resume checks do not acquire a
session writer or create a runtime.

## Signed records

Each record is a JSON object with exactly two strings, `payload` and
`signature`. The payload is the exact UTF-8 JSON document, at most 16 KiB. The
signature is a detached Ed25519 SSHSIG in OpenSSH armor, at most 1 KiB. Sign and
verify the payload's decoded UTF-8 bytes, including any whitespace. SHA-256
references are the lowercase hex digest of those same bytes.

The SSHSIG namespace is the record's schema identifier. The verifier uses the
expected host identity and namespace before decoding claims. Unknown versions,
duplicate fields, extra fields, and invalid field types refuse.

| Schema and namespace | Signer | Payload fields in addition to `schema_version` and `binding` |
| --- | --- | --- |
| `agent-session.resume-move-ticket.v1` | Host B | `issued_at`, `expires_at` |
| `agent-session.resume-move-stop-proof.v1` | Host A | `ticket_sha256`, `source_generation`, `account_binding_revision`, `source_checkout_sha256`, `stopped`, `issued_at`, `expires_at`, `history`, `lineage {opener, parent, role}`. `lineage` is always present (all `null` for a root without an opener or role); a proof without it is refused |
| `agent-session.resume-move-no-writer.v1` | Host B | `stop_proof_sha256`, `verdict` with the value `aborted_no_writer` |

Every binding carries the following fields.

| Fields | Meaning |
| --- | --- |
| `move_id`, `nonce` | Unique move UUID and fresh B-generated UUID |
| `source_host`, `destination_host` | Distinct, locally configured signer identities |
| `source_session_id`, `source_incarnation` | Retained managed record ID and exact source runtime incarnation UUID |
| `provider`, `provider_session_id` | `codex` or `claude` and the provider conversation UUID |
| `account` | Shared broker account alias |
| `destination_checkout_sha256` | Digest of the checkout binding pinned by B |

Hosts use dedicated local Ed25519 signing keys and a host-local OpenSSH
allowed-signers file with an exact principal and public key for each trusted
peer. Operators provision the private keys locally and distribute only their
public keys. The verifier receives absolute local paths for `ssh-keygen` and
the allowed-signers file. It requires the SSHSIG-capable OpenSSH command and
uses the configured allowlist as the trust root.

## History and checkout binding

`history` contains `role`, `relative_path`, `bytes`, and `sha256`. The
transfer contains a single regular file with the exact original conversation
bytes and the signed metadata. Provider and role must agree.

| Provider | Role | Relative path and destination |
| --- | --- | --- |
| Codex | `codex_rollout` | `sessions/YYYY/MM/DD/rollout-…-THREAD.jsonl` under a B-owned Codex home |
| Claude | `claude_transcript` | `THREAD.jsonl` under the B-owned Claude project directory derived from B's verified checkout |

The destination uses its own broker and provider configuration and rebuilds
local indexes. Credentials, signing keys, bearer tokens, auth files, keychain
entries, environment dumps, runtime capabilities, managed session records,
locks, provider databases and WAL files stay local. A history must be
self-contained. Paginated/DB-backed histories, archived histories, and
transcripts with required external files cannot use this single-file contract.

### Codex history

For Codex 0.180.0 at `cc8ab2ea5654c15673ca3095fee461c88429a0c3`,
[local resume][resume] reads the latest model context from the [rollout
lineage][context]. A compaction can limit model context without deleting
earlier turns. [Reopening the writer][persist] projects durable JSONL into
local SQLite. [Projection][projection] starts at byte zero without a checkpoint
and [turn pages][pages] read those rows. A standalone default rollout therefore
contains the conversation data for both reads. The destination builds its own
indexes. A [history base][base] can require another rollout, and [external
images][images] can require separately stored bytes.

This is source evidence. Paginated transfer remains disabled pending a
clean-home check of earlier pages and continuation. For a new thread the
experimental [app-server request][mode] can select `historyMode` of `legacy`.
The [CLI][tui] requests paginated persistence by default.

[resume]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/app-server/src/request_processors/thread_processor.rs#L5341-L5381
[context]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/thread-store/src/local/model_context.rs#L31-L96
[persist]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/app-server/src/request_processors/thread_processor.rs#L4755-L4779
[projection]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/thread-store/src/local/thread_history_materialization.rs#L98-L155
[pages]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/thread-store/src/local/thread_history/read.rs#L126-L155
[base]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/thread-store/src/local/rollout_lineage.rs#L330-L364
[images]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/rollout/src/images.rs#L1-L24
[mode]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/app-server-protocol/src/protocol/v2/thread.rs#L129-L132
[tui]: https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/tui/src/app_server_session.rs#L3409

Host A binds its canonical cwd to the provider history. Host B pins a local
checkout mapping and checks it again at admission. The source cwd digest
describes the cwd recorded in the imported history. B opens files only under
its configured local roots and launches with its verified local cwd. A's
absolute paths are never used as B filesystem paths.

Claude records the shell's current directory on each transcript row, so one
conversation can record the checkout root and then subdirectories. The source
cwd digest binds the checkout root. Every recorded cwd must be that root or
below it. The check compares normalized absolute path components without
reading the filesystem, so a symlink cannot move a path into the root. A cwd
outside the root, or one that is relative or not normalized, refuses with
`resume-move-transcript-cwd-outside-checkout`.

## Freshness and refusals

Ticket and proof timestamps are UTC Unix seconds. Each validity interval is
positive and at most one hour. For admission, reject an expired record or a
record issued more than 60 seconds in the future. A proof may be issued up to
60 seconds before the ticket's issue time to allow for clock skew, and its
expiry must be within the ticket's expiry. The file's byte count and hash
must match the signed snapshot regardless of copied file timestamps. Expiry
does not release the source fence.

The verifier and lifecycle commands return typed reasons.

Use `agent-session resume-move stop --session ID --incarnation UUID --format json`
from the local owner account to gracefully exit an idle source without deleting
its managed record or altering its history.

Stop requires provider-hook activity bound to the exact runtime and conversation,
with phase `waiting` and no current turn. It accepts authoritative waiting or
observed Claude waiting with a completed last turn. Claude can confirm completion
with `idle_prompt` or a native idle observation after a qualifying `Stop` at the
same activity revision. A pending `Stop` without confirmation stays busy.

Stop holds the activity and ingress locks through exit submission. A new prompt
that has announced ingress blocks stop even while the stored phase still reads
`waiting`. Claude also stays busy while delivered input awaits acknowledgement
or the last turn still records background tasks, even with a clear footer.
These cases and working, starting, needs-input and current turns return
`resume-move-source-busy`. Unknown activity returns `resume-source-unknown`,
including when a fresh unavailable Claude observation makes the completed
turn's activity unknown at the same revision.

The command waits up to 30 seconds
for the provider to exit and does not force termination. The local
`cli.agent-session.resume-move-stop.v1` receipt reports the observed stopped
incarnation, generation, provider conversation and settled account binding.
Export re-verifies the current source under its own locks, even if the source
has an earlier receipt. Only the signed stop proof is transferable.
The [same-host resume check](../runbooks/session-lifecycle.md) may report
`stop_gaps` after independently verifying runtime exit. That observation
cannot satisfy a move's stop verdict or replace its proof.

| Code | Condition |
| --- | --- |
| `resume-move-proof-invalid` | Malformed, unauthenticated, or tampered record |
| `resume-move-proof-expired` | Invalid window, expired, or future issued |
| `resume-move-binding-mismatch` | Wrong move, nonce, or signed record reference |
| `resume-move-session-mismatch` | Wrong source record, incarnation, provider, or conversation |
| `resume-move-target-mismatch` | Wrong source or destination host |
| `resume-account-mismatch` | Account differs from the original binding |
| `resume-source-live` | Stop verdict is false |
| `resume-move-source-busy` | The local source has active input, work, or recovery |
| `resume-move-source-already-stopped` | The exact source is already stopped, with a fresh local receipt in `details.receipt` |
| `resume-source-unknown` | Source admission or stopped-runtime evidence is incomplete |
| `resume-move-path-mismatch` | Checkout binding differs |
| `resume-move-transcript-cwd-outside-checkout` | A Claude transcript records a cwd outside the planned checkout root |
| `resume-move-history-stale` | Staged history differs from the snapshot |
| `resume-move-history-unsupported` | Missing or unsupported Codex history, unclassified Codex plan, or unsupported file role or placement |
| `resume-move-destination-writer-present` | Destination reports an existing writer |
| `resume-move-ssh-keygen-unavailable` | Configured executable is missing or lacks SSHSIG |
| `resume-move-trust-unavailable` | Configured trust file cannot be used |

Cryptographic verification and a matching snapshot establish evidence for
admission. The lifecycle owner must still serialize admission against abort,
confirm destination writer absence, and retain a terminal receipt before
recovering A. A no-writer receipt matches the exact signed stop proof even
after the proof's admission window expires. Unknown or admitted outcomes
keep A fenced.

## Read-only source plan

`agent-session resume-move plan --session ID --incarnation UUID
--destination HOST --format json` inspects the retained source and responds
with `cli.agent-session.resume-move-plan.v1`. Configure
`AGENT_SESSION_RESUME_MOVE_HOST` with the source host's signing principal.
Planning can run before the source stops and does not acquire a writer or
resolve credentials.

The plan returns the exact managed ID, incarnation and generation, provider
conversation and settled account binding, source checkout digest, and file
placement and size. The source-relative path is below the selected source
provider home. The destination-relative path follows the provider placement
table above. When the cwd belongs to a Git checkout with a configured remote,
the plan includes a digest of the canonical repository identity, the HEAD
commit, and the cwd relative to the checkout root.

Codex plans include `data.history_mode`. A missing mode in the first
`session_meta` record normalizes to `legacy`. Only that mode is eligible.
Malformed metadata, a first line over 64 KiB, a non-null `history_base`,
missing content or an unsupported mode refuse before exit. Stop repeats
the check under its input guards. Export and recovery read the stopped
file independently. Stage and admission check the staged bytes again.

Upgrade both endpoints before a Codex move. Both forms of `prepare` require
the explicit mode. A destination without this field rejects the plan during
strict decoding. The classification is exchanged only during preflight.
Stored reservations, signed records and Claude plans keep their existing shape.

The source fence uses the existing conversation guard and checks that all
source writers have stopped. Recovery requires the exact signed abort receipt
and rechecks the source snapshot before releasing the fence.

For source mutation, configure `AGENT_SESSION_RESUME_MOVE_SSH_KEYGEN`,
`AGENT_SESSION_RESUME_MOVE_SIGNING_KEY_FILE`, and
`AGENT_SESSION_RESUME_MOVE_ALLOWED_SIGNERS_FILE` with absolute local
paths. The signing key stays in an owner-private file and the allowlist
pins the local signer and the participating peers. A stopped source export
consumes a private destination ticket and names the expected host and
incarnation explicitly. Source recovery consumes a private no-writer
receipt for the retained move ID.

## Destination reservations

The read-only `resume-move prepare --check` command takes the source plan file,
a move UUID, and the proposed local cwd. It checks the mapped checkout, account
roster, provider capability, and existing conversation writer evidence. A
different path requires matching Git repository identity, HEAD, and relative
cwd. The reservation pins the canonical local directory and its filesystem
identity. The destination rechecks it before admission.

A reserved destination returns a newly signed ticket and its private staging
home. The transfer copies only the one history file. `resume-move stage`
checks the ticket and stopped source proof against the local snapshot.
Immediately before native start, the destination rechecks the exact proof,
checkout and bytes under the same control lock used to abort. Provider
argument overrides are refused for a move. Codex recreates local indexes in
the destination provider home. Claude uses B's verified broker account and
installs the exact transcript in the local project directory after writer
admission. The move supports the short ASCII project encoding and refuses
existing transcripts with the same conversation ID. Claude sidecars such as
subagent transcripts, spilled tool results, MCP task files, and uploads are
outside the single-file contract.

Before admission the destination checks provider capability and runtime
readiness, such as the private socket directory. A deterministic failure
refuses with `resume-unsupported` and leaves the move staged, so abort still
issues a no-writer receipt. An explicit `--id` that names an existing managed
session on B refuses with `session-exists` at the same point, in preflight
and in start. The destination reserves the conversation with durable writer
admission. It takes the session writer lock immediately before launching.
An abort records a terminal tombstone before signing the no-writer receipt.
The same move cannot be admitted after that tombstone. A lost proof transfer can supply
the original proof file to `resume-move abort` for exact receipt binding. A
missing proof cannot authorize source recovery.

## Direct move sequence

1. On A, create a read-only source plan with `resume-move plan`.
2. On B, run `resume-move prepare --check --plan-file FILE --move-id UUID --cwd CHECKOUT`.
   This takes no writer and creates no reservation. After success repeat without `--check`.
   The output includes a signed destination ticket and B's staging directory.
3. Stop the source on A. Run `resume-move export --session ID --incarnation UUID
   --destination HOST --ticket-file FILE` and retain the signed stop proof.
4. Transfer the one history file to B at its manifest path in the staging
   directory. Run `resume-move stage --move-id UUID --proof-file FILE`.
5. On B, run the direct start command above. Add `--check-resume` for a
   read-only check. The checks bind the exact account, conversation, checkout,
   and signed snapshot. A successful start records the managed session ID and
   runtime incarnation with the move.
6. Before writer admission, `resume-move abort --move-id UUID` can record a
   terminal abort and return the signed no-writer receipt. After a proven
   pre-launch failure, it can issue the receipt for the existing terminal
   abort. If B never staged the proof, supply it with `--proof-file`. On A, run
   `resume-move recover --move-id UUID --receipt-file FILE` to release its fence.

Use `resume-move status --move-id UUID` on B after an interrupted start. An
admitted writer without a recorded result stays unresolved. An unresolved
move cannot authorize source recovery.

## Proven pre-launch failure

The destination persists `writer_admitted` before opening the Claude account
or preparing its transcript. If account preparation or transcript preparation
fails before publication is attempted, the admitting start can record
`aborted_no_writer`. The destination checks the exact reservation and retained
proof under its control lock and confirms that no managed session, writer
lock, or destination transcript appeared. The failing start returns
`resume-move-aborted`, and the same move ID cannot launch or retry.

Run `resume-move abort --move-id UUID` on B to issue the existing signed
no-writer receipt. A stays fenced until `resume-move recover` verifies that
receipt against its retained stop proof and unchanged source history.

## Unresolved destination outcome

An uncertain transcript publication, a launch failure without a recorded
result, or an interruption without pre-launch proof leaves the move in
`writer_admitted`. Absence of a runtime or expiry of the ticket cannot
establish that no writer started.

Observable behavior while a move is in this state:

- `resume-move status --move-id UUID` on B reports `writer_admitted` with no
  recorded session. `created` means the start finished and names the session.
- `start` for the same move refuses with `resume-move-outcome-unknown` and
  never launches a second writer.
- `resume-move abort` refuses with `resume-move-destination-writer-present`,
  so no no-writer receipt exists.
- On A, `resume-move recover` needs that receipt, so A stays fenced and an
  ordinary resume of the conversation on A refuses with
  `resume-move-source-fenced`. Expiry does not release the fence.

What to inspect on B:

1. Run `resume-move status` and note the state and any recorded session.
2. List the managed sessions on B and look for one for the move: the ID passed
   with `--id`, otherwise `move-` followed by the move UUID. Check whether its
   provider pane is running. An ID that already named a session refuses before
   admission, so a session found under the move's ID after admission belongs to
   the move.
3. Check whether the staged provider home still holds the verified history.

What to do:

- If a managed session for the move exists on B and is running, the
  conversation continues there. Leave A fenced. A is the stale copy.
- If no session or pane exists, B has probably not started a writer, but the
  tooling cannot prove it. Do not edit or delete the move store, the fence
  ledger, or the lock files by hand. Keep A fenced and report the move ID.
- Release of A requires a signed no-writer receipt bound to the retained source
  proof. An unresolved move keeps A fenced.
