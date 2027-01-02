# Claude same-account auth recovery v1

The serve daemon reconciles current-runtime Claude authentication incidents on
its existing 15-second observation loop. Managed session and provider
conversation identities remain stable; a successful stop/resume advances the
runtime incarnation and generation. Account failover follows the separate
[policy-gated failover contract](auth-failover-v1.md).

## Prompt quarantine

A committed current-runtime `auth_failed` incident fences new Claude prompts.
The activity authentication failure also fences input if the bounded incident
store cannot admit another incident. CLI sends, structured HTTP prompts, raw
terminal input, automatic continuations and mailbox notifications share this
admission rule. `allow_blocked`, bare Enter and printable keys cannot bypass it.
Control keys that do not submit text remain available for interruption.
Unavailable incident storage fails closed for prompt input.

Operator `restart` remains available for a quarantined runtime, with or without
`--force`. After the existing runtime identity, idle/empty-composer checks and
input fence, only the restart controller's fixed `/exit` command bypasses prompt
quarantine. A sealed internal command authorizes that single lifecycle input;
CLI, HTTP, raw terminal and mailbox input cannot construct it. Sending `/exit`
through those input paths remains quarantined. `--force` still overrides only
idle quiescence; runtime identity and verified-stop requirements remain in force.

HTTP quarantine returns `409 auth-quarantined`. Keyed prompt-v2 attempts retain
a `refused` receipt with admission proof (`pasted: false`, `submitted: false`);
repeating the same request key returns that receipt without dispatch.

The refusal details carry a fixed, metadata-only `reason` (`auth_failed`) and
`exit` list (`restart`, `switch_account`); they never include credential or path
data. A Claude `StopFailure` that carries `agent_id` fired inside a subagent, so
it does not end the main turn and is ignored: a subagent-only authentication
failure neither opens an incident nor quarantines the session. The main thread
never carries `agent_id`.

The recovery controller's own message under
[Continuation beside background work](#continuation-beside-background-work) is
the only prompt that passes quarantine. No other input path can construct it.

Quarantine does not replay or cancel provider tool effects. A later successful
provider turn can settle an incident through the existing health observation.
So can a turn that began after the incident and got a model answer: its first
tool call or its `Stop` settles the incident as `healthy`, because a `Stop`
beside background work never completes the turn. A submitted prompt, an
interrupt or an event of an older turn proves nothing.

Such a turn must begin with its own submitted prompt. A hook that arrives after
the failure without a new prompt opens the failed turn again, and the reopened
turn starts at that hook. Neither its events nor its completion settle the
incident. A tool call of a background subagent settles nothing either: it
carries the session's current prompt ID, so it can appear under a newer prompt
that the main thread has not answered. When the evidence is missing, the
session stays quarantined until the next answered prompt. While a reopened turn
is open, a verified recovery stays deferred. It continues once that turn ends.

An incident belonging to a replaced runtime does not quarantine an unrelated
incarnation. A controller-owned replacement remains quarantined until its
readiness check completes; a failed readiness check leaves it quarantined.

## Operator recheck

No turn can be admitted while quarantined. Scheduled or explicit same-account
rechecks verify credential publication without claiming resident adoption.
`account switch` to the account the session is already bound to
queues nothing; on a quarantined session it re-runs the broker credential
preflight and, when the failed launch's publication is known, requires a newer
publication for that account. A failed resident runtime is not settled by
publication alone.

With a strictly newer publication, the operator recheck
performs the guarded same-account restart and returns `state: restarted` once
the replacement is ready (see
[Recheck restart and waiting contract](#recheck-restart-and-waiting-contract-v1-additive));
the scheduled recheck never restarts and records `runtime_adoption_required`.
A refused or failed restart returns `runtime_adoption_required` or
`same_account_restart_failed` with `next_action: restart_same_account`,
`credential_materialized: true`, `runtime_adoption: unconfirmed` and
`provider_request: unverified` as applicable. A restart preserves every incident
and receipt.

A failed runtime launched without a publication checkpoint has no baseline, so
no publication can prove it newer. The operator recheck does not restart it and
refuses `runtime_adoption_required` with `state: provider_verification_required`
and `last_published_at: null`; the guarded manual restart remains available.

The existing automatic recovery controller remains
primary while eligible; otherwise the operator can preserve any draft and use
the guarded same-account restart when idle with an empty composer. Recheck can
settle a carried predecessor quarantine after the runtime has been replaced,
as `credentials_refreshed`; this does not prove a healthy provider request.
A refused preflight returns
`claude-account-recheck-refused` and leaves every receipt unchanged. A recovery or
failover operation still in flight is never overridden (`recovery_in_progress`).
Two states own nothing and do not refuse: a recovery that only waits for a
missing broker capability, and a recovery deferred on the idle guard after its
deadline. A later authentication failure quarantines the runtime again.

### Unchanged publication without independent provider proof

A structured Claude Code `authentication_failed` event remains authentication
failure even if it follows a transient edge rejection. An HTTP 403 alone does
not establish revocation, but also does not authorize recovery. No 403 text
matching or blanket quarantine clearing is used.

After materialization, an exactly unchanged, complete publication in the failed
launch's account, host, authority, epoch, generation and snapshot domain returns
`claude-account-recheck-refused` with `reason: provider_verification_required`
and `next_action: restart_same_account`. The fixed details record
`credential_materialized: true`, `runtime_adoption: unconfirmed` and
`provider_request: unverified`.

The broker's authority auth observation, even
`valid`, does not prove a successful provider request after the failure. The
current broker contract offers no independent request proof, so this route
refuses settlement and leaves every incident receipt and the input quarantine
unchanged. Revoked, missing, partial, invalid, older and identity-mismatched
publications retain `credentials_not_republished`; materialization failures
retain their credential preflight refusal. A strictly newer matching publication
for a failed current resident leads the operator recheck to the guarded
same-account restart, and the scheduled recheck to the distinct
`runtime_adoption_required` refusal; a carried predecessor can settle as
described above.

The operator can preserve any draft, wait for an idle empty composer, and run
`agent-session restart <session>` on the same account. This existing guarded
lifecycle route is available while authentication-quarantined: only its sealed
`/exit` input bypasses quarantine. The normal runtime identity, draft,
verified-stop, canonical conversation resume and readiness checks still apply.
Do not use `--force` as a way to preserve a draft. A refused restart leaves the
old runtime quarantined and exposes its existing actionable diagnostic.

A successful restart re-materializes the same account and advances the runtime
incarnation while retaining the provider conversation. It needs no unrelated
credential rotation or account switch. Its readiness evidence admits input for
the new incarnation; it does not mark the old incident healthy or prove runtime
credential adoption or a successful provider request. The carried last-turn
presentation drops the predecessor's authentication marker only on the exact
runtime's readiness transition, so it cannot fence
the new runtime. The original incident and journal retain the failure, and
unknown effects remain historical evidence. Only an observed healthy
provider turn proves model health; another authentication failure quarantines
the replacement runtime again. No interrupted prompt or tool effect is replayed.
Automatic same-generation recovery is not provided.

## Scheduled credential recheck

On the existing 15-second observation loop, the daemon schedules same-account
credential rechecks at +30 seconds, +2 minutes and +10 minutes from the
incident's observation. Each tick runs at most one due attempt. A delayed daemon
may run a due attempt on its next tick; it never launches a separate timer.
The recheck uses the same credential preflight and publication proof as the
operator recheck. It does not switch accounts, restart the runtime, submit input
or change the failover policy gate. Existing controller-owned recovery is never
overridden (with the two exceptions of the operator recheck);
`recovery_in_progress` is a recorded refusal.

The session-record lock covers runtime/account validation, credential preflight
and settlement. Any next-account intent, including an intent on the same runtime,
cancels this schedule with `next_account_queued`; a changed or missing applied
account cancels it with `account_changed`. Account selection and queued intent
remain unchanged. A stale daemon runtime snapshot is refused with
`runtime_changed`. A successful recheck records `credentials_refreshed` and
`recovery_path: credential_recheck`, then stops. A later authentication failure
starts a new incident and schedule. A model-health settlement also stops probes.

`auth_incident.auto_settle` exposes the scheduled runtime incarnation/generation,
`started_at_epoch`, state (`scheduled`, `settled`, `cancelled`, `exhausted`), fixed
`refusal` or null, and up to three attempts with `attempted_at_epoch` and a fixed
`result` (`started`, `credentials_refreshed`, `recovery_in_progress`,
`credentials_not_republished`, `provider_verification_required`,
`runtime_adoption_required`, `credential_preflight_refused`, or
`recheck_unavailable`). Broker details are never copied into this result.

An attempt is committed as `started` before credential work; a daemon
crash consumes that attempt, so restarting the daemon cannot repeat it without
bound. After the last refusal (or an interrupted last attempt), the quarantine
remains and `recovery_result: recheck_exhausted` triggers the existing final-result
notification and owner-unavailable escalation. If the last attempt lacks
independent provider proof for an unchanged publication or runtime adoption for a
newer publication, the final-result alert carries
`recovery_action: restart_same_account`, directing the operator to the
guarded lifecycle route above. It does not authorize a consumer to restart or
recheck automatically. Recording an alert is distinct from delivery.

This guidance does not reset a terminal recovery receipt, submit an interrupted
prompt or prove credential adoption.

If an incident still fences an in-place replacement runtime on the same account,
the daemon applies a fresh schedule from that runtime's `started_at`, retaining
the original incident identity and failed-publication proof. Its projection stays
visible with the schedule's current runtime selectors. Rebuilding the daemon
without replacing the runtime preserves the consumed budget. An unrelated
replacement that is no longer quarantined gets no schedule.

## Recheck restart and waiting contract (v1, additive)

Status: client contract frozen for nils-cli#4720. The operator recheck result
is implemented; the Automatic restart below is not implemented yet, so the
daemon neither restarts on publication nor reports its projection additions.
Clients must tolerate the new
fields being absent on older releases. Every field and value here is additive;
existing fields, reasons and exit behaviour keep their meaning.

When the current runtime is the failed one and a strictly newer matching
publication exists for the same account (as defined in Publication
prerequisite), the operator recheck and the daemon perform the existing guarded
same-account restart instead of only returning `runtime_adoption_required`. The
restart is the same lifecycle route as `agent-session restart <session>`: it runs
only when the runtime is idle with an empty composer, never with `--force`, and
a composer draft is preserved by not restarting. Readiness of the replacement
releases the quarantine. Carried-only quarantine keeps the settlement described
in Operator recheck. An unchanged publication keeps
`provider_verification_required` and is never restarted by this route.

### Operator recheck result

The operator recheck is `account switch` to the account the Claude session is
already bound to. Its outcome carries one `state` value:

| `state` | Envelope | Quarantine | Meaning |
| --- | --- | --- | --- |
| `released` | success | released | Carried-only quarantine settled (`credentials_refreshed`); no restart. |
| `restarted` | success | released | Guarded same-account restart performed; the replacement runtime is ready. |
| `waiting_for_credential_sync` | refusal, `reason: credentials_not_republished` | unchanged | No newer complete publication for the account yet; nothing is restarted. |
| `restart_deferred` | refusal, `reason: runtime_adoption_required` | unchanged | Newer publication exists, but the runtime is not idle or the composer is not empty; the daemon restarts it later (below). |
| `restart_failed` | refusal, `reason: same_account_restart_failed` | unchanged | Restart was attempted and did not reach readiness; the existing restart diagnostic applies. |
| `provider_verification_required` | refusal, `reason: provider_verification_required` | unchanged | Unchanged publication (existing behaviour). |
| `recovery_in_progress` | refusal, `reason: recovery_in_progress` | unchanged | A controller operation owns the incident (existing behaviour). |
| `preflight_refused` | refusal, `reason`: the existing preflight code | unchanged | Credential preflight refused (existing behaviour). |

Success results gain an `auth_recheck` object. Refusals keep the error code
`claude-account-recheck-refused` and their existing details (`id`, `reason`,
and where present `next_action`, `credential_materialized`, `runtime_adoption`,
`provider_request`), and add the same fields to the details:

- `state`: one value from the table.
- `restart_performed`: boolean; `true` only for `restarted` and `restart_failed`.
- `last_published_at`: RFC 3339 UTC string of the latest complete publication
  known for the bound account, or `null` when none is known or it could not be
  read. Clients show it with `waiting_for_credential_sync`.
- `blocking_reason`: present only with `restart_deferred`; one of the existing
  idle-gate values `turn_busy`, `turn_needs_input`, `turn_starting`,
  `turn_state_unavailable`, `input_unacknowledged`, `background_tasks_running`,
  `session_status_unknown`, or `composer_not_empty`.
- `runtime_incarnation`: present only on success; the incarnation that is
  current after the recheck (the replacement for `restarted`).

A recheck with no owned quarantine keeps today's plain success and has no
`auth_recheck` object.

### Automatic restart

The daemon performs the same guarded restart without an operator recheck when a
strictly newer matching publication appears for the account of a quarantined
failed current runtime. It reuses the existing `same_account_recovery`
operation and its stages; no second controller is added. A `restart_deferred`
outcome waits for the idle guard as `deferred_until_idle` does. Attempts are
bounded by the existing scheduled-recheck budget (three attempts per incident);
after the last failed or deferred attempt the existing final-result
notification is sent with `recovery_result: restart_exhausted` and
`recovery_action: restart_same_account`.

Projection additions, for clients that render the state without a click:

- `auth_incident.same_account_recovery.last_published_at`: same meaning as
  above, present in every stage (`null` allowed). In `waiting_generation` it is
  the time a client shows as "waiting for credential sync".
- `auth_incident.auto_settle.attempts[].result` gains `restarted`,
  `restart_deferred` and `restart_failed`.

No credential value, token, broker detail or path enters any of these fields.

## Ordinary replacement and evidence limits

The managed Claude adapter uses a fresh process to adopt a verified newer
shared credential. Anthropic documents a native refresh lock and retryable
lock contention in [Claude Code 2.1.248](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md#21248).
The [StopFailure hook](https://code.claude.com/docs/en/hooks#stopfailure) runs
after the turn ends and cannot request a retry. The supported
[`--resume` entry point](https://code.claude.com/docs/en/cli-reference#cli-flags)
restores the same conversation in the fresh process.

The daemon observes complete, newer publications on the existing 15-second
incident loop. The normal 30-second publication window and the 120-second
window for exact OAuth revocation still gate eligibility for policy-controlled
account failover. A session that remains quarantined on the same account
continues observing newer publications after that window, also when failover
already ended.

A broker that does not advertise the publication capability may still be
starting or updating. `capability_missing` therefore keeps the receipt in
`waiting_generation` and extends its window to the same 120 seconds. If the
capability is still missing at the end, the receipt ends as `blocked` with
`capability_missing`. A healthy turn or a replaced runtime inside the window
settles the incident, and its alert is withdrawn.

Within the window one incident restarts the runtime at most once. The operator
recheck and the controller take the same per-session operation lock, and each
is fenced to the failed runtime. When the recheck restarts first, the
controller finds a replaced runtime and settles without an effect. When the
controller acts first, the recheck is refused with `recovery_in_progress`, or
with the incarnation conflict once the runtime changed.

For each affected session and generation, the daemon materializes the bound
account and invokes the matching `claude-cli diag rate-limits --format json`
in an isolated cache with only that account's configuration. The authenticated
usage read is read-only. It is not a model turn, does not send session input,
and does not replay a prompt or tool request. A cache response, credential
materialization, an authority status, or a provider process becoming ready is
not proof of request success. Changes to the publication during the read
invalidate the attempt. A failed read leaves quarantine in effect and does
not stop the runtime. The daemon records the fixed reason and waits for a
newer generation before attempting verification again.

After provider success, the controller holds quarantine through replacement
readiness. It uses the same idleness predicate as conditional Claude
retirement, including current native state, provider ingress and an empty
composer. Busy or unverified idleness defers restart. The next idle tick
reuses the proof if the publication is still current. The restart preserves
the same account and canonical provider conversation, uses the normal host
notice configuration, and does not force an active or indeterminate session.
A runtime that is already stopped when its publication verifies has no pane
to guard, so it is resumed at once through the same path rather than deferred.

The restart also stays deferred, for a running or a stopped runtime, while it
would not open the conversation that the provider showed last. The recorded
reason is `conversation-switch-unfollowed`, `resume-source-live` or
`resume-source-unknown`. The session stays quarantined. When the provider
shows the bound conversation again, the next idle tick restarts it. When the
binding moves instead, through `rebind` or a `/resume` that is followed, the
recovery ends as `blocked` with `binding_or_conversation_changed`, and the
user restarts the session or switches the account by hand. For a stopped
runtime, `agent-session resume` is the way out.

The optional `auth_recovery` board and glance field records the account
nickname, generation, whether provider verification succeeded, and outcome
(`re_verified`, `deferred_until_idle`, `restarted`, or `still_failing`). A
refusal has a fixed, credential-free reason. The board's
`auth_recovery_summary` contains one row per visible machine, account, and
generation and counts verified, restarted, deferred, and still-failing
sessions. A restarted session appears under its replacement incarnation.
No provider body, token, or configuration path enters these projections.

## Result at the deadline

A receipt can pass its deadline while the runtime is still quarantined and no
failover owns the outcome: the restart is deferred, or the recovery is blocked.
The incident then gets `recovery_result: recovery_deadline` and its
notification. `same_account_recovery.last_reason` names the condition. The
status stays `auth_failed`, and the controller keeps watching for the end of the
condition. From then on an operator recheck restarts the runtime or names what
blocks it in `blocking_reason`. A later result, such as `healthy`,
`runtime_replaced` or `recheck_exhausted`, replaces this one.

## Continuation beside background work

A background shell task can outlast the failed turn by hours. Claude Code then
reports `status: shell`, and a restart would end the task. When the restart is
deferred only for this, the receipt keeps the state `deferred_until_idle` with
the separate reason `background_work`; a running turn keeps `working`.
Lifecycle commands that wait for idle still report background work as `working`.

The controller then sends the fixed auto-resume continuation once to the running
process. All of these must hold:

- The newer publication passed provider verification and is still current.
- The runtime, conversation and account are those of the failed turn.
- No turn, provider event, tool call or permission prompt is open, except a
  call that the failed turn abandoned (below).
- The native report is `shell` before and after the composer check, and the
  composer is empty.
- The runtime's native notice module is attached. The controller never types
  this message into the terminal. Without the module it only waits.

The message uses a durable send key made of the runtime and the publication
snapshot. The key is claimed before the send, so a crash before the receipt is
saved cannot send twice, and one publication continues a runtime only once.
`same_account_recovery.continuation` records `submitted`, or `unknown` when a
claimed send has no confirmed outcome. Either value ends the incident's right to
another continuation. A refusal before the claim sends nothing and records
nothing; a later tick may try again.

A failed turn can leave a tool call open in the activity record, because the
provider sends no result for it. The receipt then shows
`provider-tool-pending`. If the provider itself reports `idle` before and after
the composer check, no tool runs, and the session gets the same single
continuation. When that message is spent, or the notice module is not attached,
the guarded restart proceeds instead; an attached client still defers it. While
the provider reports `busy` or `shell`, a tool may still run, so nothing is sent
and nothing restarts.

The continuation proves nothing about health and does not lift quarantine. A
healthy turn ends the receipt as `recovered_in_place`. A second authentication
failure leaves the session on the path above: it waits for idle, then takes the
guarded restart.

## Publication prerequisite

At account binding and each launch, the broker's `list --provider claude`
response must advertise `capabilities: ["credential_state_v1"]` for generation
tracking. The consumer then reads `credential-state --provider claude --account
<nickname> --format json`. Each invocation has a two-second deadline and uses
the existing bounded broker process runner.

The response schema is `agent-session.credential-state.v1`. Recovery requires
matching provider/account, host identity, authority version and snapshot, plus
a currently `published` completion receipt. The target, authority view and
`last_published` receipt must agree on version and snapshot; policy revisions
and publication timestamps must agree. All required stores must be verified,
including account credentials, account configuration and directory preparation.
Partial, pending, missing and blocked publications never authorize a restart.
Revoked, expired and invalid authority observations do not authorize it either.

The token-free launch checkpoint records account, host, authority UUID,
authority epoch UUID, decimal generation and snapshot UUID, bound to that
runtime incarnation. A replacement must have a strictly higher numeric
generation and a different snapshot in the same account, host, authority and
epoch. Binding revisions, timestamps, successful materialization and an old
`last_published` receipt do not substitute for that evidence. Unknown broker
fields are not copied into checkpoints or recovery receipts.

With a launch checkpoint, neither automatic recovery nor account recheck
adopts a publication from a different authority epoch. A verified receipt
proves delivery but cannot establish which epoch came first. Generation
numbers are comparable only within one epoch.

To recover manually, preserve any draft, wait for an idle session with an
empty composer, and run `agent-session restart <session>` on the same account.
The guarded restart records the verified publication as the new runtime's
checkpoint. Readiness admits input. Only a successful provider turn confirms
model health.

Compatibility launches remain supported without this capability. A runtime
without a launch checkpoint cannot tell which generation it holds, so it has
no baseline to compare against. Its receipt records no baseline and, on its
first poll, it adopts the first complete publication for the bound account
through the same verification, stop and canonical resume path, once. That
publication may be the generation that already failed, or one older than a
rotation still being delivered; a failed provider verification then keeps the
quarantine and nothing is stopped. The replacement is then unfenced with receipt `runtime_resumed`,
never `recovered`. The replacement runtime records its own launch
checkpoint, so a later failure needs a strictly newer generation as above.

A checkpoint naming another account is contradictory evidence and reports
`launch_generation_missing`. Missing advertised capability reports
`capability_missing`. Both remain quarantined. Enabling production
publication and launching tracked runtimes are deployment-owner duties.

## Bounded recovery and crash behavior

The optional `auth_incident.same_account_recovery` object uses schema
`agent-session.claude-auth-recovery.v1` and records one durable
operation UUID, original conversation, baseline/replacement publications,
deadline, poll count, state, fixed reason, replacement runtime selectors and
unknown-effect metadata. It is retained with the original incident; it is not
an independent public history endpoint. Current-runtime incident projections
retain their existing visibility rules.

The controller commits identity and its publication deadline before broker or
lifecycle work. Waiting ticks release their per-session locks. An account
intent, changed conversation, invalid canonical resume metadata, or superseded
runtime blocks the operation. It never selects another account. An attempt is
committed before the provider read, so a daemon interruption does not turn an
unknown result into success. The provider read does not hold the lifecycle
record lock. Its result is applied only if the exact incident, runtime, and
account still own the attempt.

Claude currently exposes no supported credential reread operation. The
controller revalidates the exact publication that passed provider verification,
and the replacement launch must capture that same publication. If the
publication changed, a later generation needs independent verification.
Existing exact-runtime stop proofs and restart readiness deadlines remain
mandatory. A healthy provider turn on the old runtime can settle the incident
before provider verification is committed. After verification, a verified
deferred restart stays scheduled only while the turn that was in flight at the
failure completes; a turn that began after the incident, on the same runtime,
generation and account with no account switch pending, settles the incident and
ends the receipt as `recovered_in_place` without a restart.

Stages are `waiting_generation`, `verifying`, `deferred_until_idle`,
`stopping`, `stopped`, `resuming`, `awaiting_ready`, `runtime_resumed`,
`recovered_in_place`, and `blocked`. A per-session operation lock and the
session record lock serialize effects. A persisted replacement identity can
reconcile readiness after a controller crash. A `resuming` attempt with only
the old durable identity reports `resume_outcome_unknown`, never launching
again blindly.

`unknown_operation_count` counts nonterminal leases and abandoned leases without
an effect outcome observed after stop. This includes leases already retired by
the provider's exit wrapper.
`unknown_in_flight_effects` lists at most eight lease/claim selectors with
`state: "unknown"`; a larger count explicitly indicates omitted selectors.
Tool arguments, targets, execution capabilities and outcomes are excluded.
`untracked_effects: "unknown"` covers provider effects without registered
leases, and `replayed: false` records that the controller replayed no
interrupted prompt or tool request. Existing lease retirement records them as
abandoned without claiming their external effects failed or completed.
