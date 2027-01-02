# Serve prompt submission v1

Part of [Serve API v1](serve-api-v1.md). Its scope and shared rules also apply here.

The proposed [owner prompt intent design](owner-prompt-intent.md) requires
explicit caller intent and a coordinated wire migration. It is design only;
the contract below describes implemented behavior.

## Authenticated writes and prompt submission

- `POST /sessions` (create), `PATCH /sessions/{id}` (title update), `POST /sessions/{id}/send`,
  `POST /sessions/{id}/prompt`, `POST /sessions/{id}/draft-clear/v1`,
  `POST /sessions/{id}/resume`,
  `PUT /sessions/{id}/account`,
  `PUT /sessions/{id}/auto-resume`, `DELETE /sessions/{id}/auto-resume`,
  `POST /sessions/{id}/attachments?filename=...`,
  `DELETE /sessions/{id}` — writes, require a bearer token.
- `POST /sessions/{id}/prompt` submits prompt content through a supported provider control plane. The
  compatibility route accepts `{ "text": "...", "expected_session_incarnation": "launch-id" }`; the
  incarnation is optional for older clients, and a new daemon validates it against the authoritative
  runtime under the session-record lock before provider dispatch. Clients that require a cross-version
  fence use `POST /sessions/{id}/prompt/v2`, which requires both fields, rejects unknown fields, and is
  absent from older daemons so they fail before provider dispatch. A replacement returns HTTP 409
  `session-incarnation-conflict` without submitting.

  Check `GET /sessions` for `data.capabilities.telegram_message_id: true`
  before adding `"telegram_message_id": "12345"` to `/send`, `/prompt` or
  `/prompt/v2`. This optional archive label must be a string of 1–19 ASCII
  decimal digits starting with 1–9. Invalid values return HTTP 400
  `invalid-telegram-message-id` before dispatch. The id is local to one chat.
  It grants no authority and is independent of the request id and native
  client message id. A keyed replay keeps the original delivery label.
  Without the field, `console` records only that the input used the API.

  Success returns `submitted: true` plus the locked `session_incarnation`, while the provider turn id
  remains private. These mutations never send multiline text through terminal keys; unsupported or
  not-yet-ready sessions fail closed.

  By default, if Codex acknowledgement is lost, the route treats the prompt as submitted
  when it confirms that the exact recorded tmux runtime has stopped. It probes the runtime
  identity recorded for the locked session, not the reusable tmux session name. Missing
  identity, probe errors and a runtime that remains live leave the outcome unknown.

  Managed Codex prompts submit supported session-owned image uploads as native
  app-server input. See [image input and limits](history-images-v1.md#native-codex-prompt-attachments).

  For ordinary Claude prompts, success means Claude's `UserPromptSubmit` hook started a new turn within the
  acknowledgement wait, a newly appended provider queue record matches the complete prompt, or the complete
  whitespace-free prompt gains a pane queue sighting relative to a readable pre-submit snapshot.
  Acknowledgement snapshots are captured under the same session-record lock as their own paste, so concurrent
  requests cannot reuse an earlier lock holder's evidence. A pre-existing
  sibling or identical entry alone cannot acknowledge the new attempt; a shared prefix never suffices.

  A queued paste can carry one outer `pasted_content` wrapper. The opening
  and closing IDs must agree, the enclosed text must match exactly, and
  nested wrappers do not count. The same rule applies on receipt lookup.
  Missing or ambiguous baseline pane evidence cannot prove a queue transition, but a new matching provider
  queue record can still confirm it. A tool-call turn can absorb the queue at its next tool call, so any proven
  sighting within the wait suffices. The queued case adds `queued: true` and the client MUST NOT resend it.
  A new turn omits `queued`. Without `require_idle`, when neither is observed the route answers
  HTTP 500 `structured-prompt-outcome-unknown`. Guarded outcomes follow the HTTP 409 rules below.

  Claude drops input typed while it compacts its context. When the pane shows the compaction status
  just above the composer, the route queues the request instead of pasting: it waits without holding
  the session-record lock, re-checking the pane every 250 ms, and pastes once compaction ends, which
  then follows the acknowledgement rules above (`submitted`, exactly one paste). The wait is bounded
  at 60 seconds. Past it the route answers HTTP 409 `claude-compaction-in-progress` and the keyed
  receipt is `refused` with that code. Nothing was pasted, so the refusal is retryable: after it, a
  client may mint a new attempt ID for the same outbox item. The compaction signal is the status
  line of the visible pane, because the provider's native state does not report compaction; a pane
  that cannot be read is treated as not compacting. Idle and busy-turn submissions do not wait for
  compaction.

  A provider event that is still being written holds the ingress lock, and its writer needs the
  session-record lock. When the admission before the paste finds one, the route releases the record
  lock, waits 250 ms and repeats every check, including the launch id and the composer. That wait is
  bounded at 5 seconds from the first such sighting. Past it the route answers HTTP 500
  `send-provider-event-pending` and the keyed receipt is `refused` with that code: nothing was
  pasted, so a client may mint a new attempt ID. The receipt outcome, not the HTTP status, proves
  non-delivery. The admission that succeeds keeps the ingress lock across the paste and its Enter,
  and nothing after the paste is retried or reported as unsent.

  A keyed attempt (`request_id`) runs this wait detached from the HTTP request, so a client may
  disconnect at any time: the claimed attempt still reaches a terminal receipt. The first sighting
  of compaction or of a pending provider event records a durable waiting marker beside the claim;
  the daemon removes it under the session-record lock immediately before the paste, so a marker
  without a result always means nothing was pasted. While it exists, a lookup or a POST with the same key returns the non-terminal
  receipt `outcome: "pending"` and never pastes again: a same-key POST answers HTTP 202 with
  `data.pending: true`, and a lookup answers HTTP 200 with `receipt.outcome: "pending"`. The
  terminal results include `submitted` after exactly one paste, `refused` with
  `claude-compaction-in-progress` or `send-provider-event-pending` once its bound passes, `refused`
  with the code of a check that fails on a later attempt, and `refused` with
  `prompt-attempt-abandoned` (HTTP 409) when the daemon restarts during the wait.

  The first keyed POST holds its HTTP response until the terminal result and answers `pending`
  only to a later same-key request; it keeps running if its client disconnects. A refusal at the
  bound returns after about 60 seconds. A prompt pasted just before the bound waits for the pane
  (up to 4 seconds) and its acknowledgement (up to 7 seconds), so the response can take about
  71 seconds, or 76 when a provider event is then pending; a client deadline SHOULD be at least
  80 seconds.
  In every refusal nothing was pasted, so the client may mint a new attempt ID. A session holds at most 8 in-flight
  keyed attempts of any kind, not only compaction waits; beyond that a new keyed attempt is `refused` with `prompt-attempts-saturated`
  (HTTP 429). A client SHOULD poll the receipt lookup after a disconnect instead of resending, and
  SHOULD NOT treat a shorter deadline as a failure. An unkeyed request still waits inside the request. Waiting requests
  are not ordered among themselves. The `require_idle: true` guarded route never waits: it refuses a
  busy session as `busy`.

  Direct structured replies through either route inspect the composer under the
  submission's session-record lock before terminal paste or native dispatch.
  A fresh observed owner draft returns HTTP 409 `composer-not-empty`, preserving the
  draft and sending nothing. An unchanged observed draft older than the configured
  bound follows [saved stale draft admission](stale-drafts-v1.md). An unreadable
  or ambiguous composer returns HTTP 409 `composer-unobservable`, also before dispatch. These refusals preserve
  account/input control state and automatic recovery settings. The check uses
  the existing exact composer observation limits in [Send v1](send-v1.md).
  It is non-atomic against human keystrokes or provider redraws after the check.

  A `composer-unobservable` refusal also names the observation step that
  failed, as `observation` in `error.details` for the unkeyed route and in the
  refused receipt (`error.details.receipt.observation`) for the keyed route.
  A multi-row Claude composer that cannot be read exactly is refused with a
  message asking the owner to send or clear the draft first; it is not saved or
  cleared by the refusal.
  The value is one of:

  - `capture-failed`: the terminal capture failed.
  - `pane-unparsable`: the capture holds a sequence the reader rejects.
  - `composer-not-located`: no input region, as when a dialog or picker
    replaces the composer.
  - `region-not-single-row`: the input region spans more than one row, as with
    adjacent owner input.
  - `footer-dialog-hint`: a dialog hint sits below the region.
  - `queued-hint-not-admitted`: a queued-reply hint where it is not admitted.
  - `paste-placeholder`: the row shows a paste placeholder.
  - `suggestion-literal-unstyled`: the row holds a suggestion's wording
    without dim styling.
  - `row-unrecognized`: the row cannot be located or does not start with the
    prompt glyph.

  The label names the rule that failed. It is a fixed word and never carries
  pane text, a path or raw output. The field is additive and absent for other
  refusals and for receipts written before it existed; the code and status are
  unchanged.

  Native `send-idle-unobservable` refusals retain the fixed
  `native_idle_reason` in the refused receipt, including durable lookup, and
  render its recovery as `error.hint`. These use the
  [Send v1 native idle reasons](send-v1.md#observation-limits), never raw
  provider error/status content. Non-native idle failures omit this field.

  A Claude queued-reply hint is empty only when its sole input row is the
  native dim-styled hint and contains no owner text. A second direct reply is
  then admitted. Unstyled literal text matching the hint, or owner input beside
  it, is treated as owner input under the draft admission policy above.

  Codex numbered dialogs do not prove an empty composer and return
  `composer-unobservable`; no keys are sent to select an option. Once the dialog
  is resolved, retry only after observing an empty composer, using a fresh
  request ID after a keyed refusal. Unreadable panes still refuse, and refusals
  leave recovery armed. An empty composer behind a working Codex turn remains
  admitted, subject to the existing provider controls.

  After empty admission and a completed Claude text paste, both prompt routes
  inspect the physical and joined composer before Enter. Visible conflicting
  input or a confirmation control blocks Enter. A paragraph break can obscure
  row boundaries. Visible edits on either side still block Enter, including
  changes to spaces inside a row. An ambiguous layout alone cannot authorize
  a retry or removal of the paste.

  Such a conflict is terminal for the send (`send-composer-mismatch`): no later
  Enter, first or retry, is sent, whether later reads fail or look clean. An
  empty composer, a paste that is still arriving and a drawn wrap are not
  conflicts.

  A lone paste marker must match
  the joined read and pass the [ownership proof](send-v1.md#claude-submitted-paste-ownership)
  before each Enter. Mixed, changed or unproven markers block the key. If at
  least one capture shows a nonblank pane and neither shows a dialog, a
  conflict or a marker, an unrecognized composer permits one Enter.
  A retry requires the exact paste or the same proven marker.
  Guarded delivery rechecks identity and idle state before each Enter.
  A change in identity blocks the key even when the
  composer is unreadable.

  If both captures fail or return only whitespace before the first Enter, the
  guard reads both again and repeats every check until one shows a pane. If the
  send deadline comes near first, it withholds Enter with
  `send-composer-unobservable`. The receipt records
  `observation: "capture-failed"`. If cleanup cannot verify removal, the
  outcome stays `unknown` and the paste may remain in the composer. Check
  `composer_cleanup` and reconcile the same request ID. Repeating that
  request sends neither another paste nor another Enter.

  During the POST wait an ordinary Claude prompt requires a new provider turn
  or matching queue evidence. Keyed `!` replies require shell input instead.
  A cleared pane or a stopped runtime alone leaves delivery unknown.
  Cleanup repeats the ownership proof before removing a marker.
  Image labels and initial creation prompts keep their separate handling.

  The direct Claude route sends prompt text in a bracketed paste. An existing
  PNG, JPEG, GIF, or WebP path can appear on its own line, with optional quotes.
  When the prompt also contains other text, delivery preserves the LF between
  rows so Claude can recognize the path separately. Claude owns recognition
  and attachment. Missing paths and paths embedded in prose receive ordinary
  text delivery. Text-only multiline prompts retain tmux's CR separators.

  A prompt consisting solely of an existing image path can use Claude's
  observed image label for acknowledgement. With a caption, a new queue record
  can prove delivery even when the composer wraps or collapses the text.
  It must start with the expected number of consecutively numbered image labels
  followed by the exact caption, optionally inside one matching
  `pasted_content` wrapper. Only the spacing between labels and before
  the caption or wrapper may vary. Receipt lookup applies the same check to records
  appended after the original baseline, without sending more input.

  An explicit owner clear followed by another submission remains available.
  Stale-draft admission saves the exact observation durably before using the
  existing cleanup keys; it never submits the draft or sends Ctrl+C. Direct replies
  retain their existing provider acknowledgement and queue confirmation rules
  when the composer is observably empty. Initial creation prompts and internal
  coordination notifications retain their separately owned admission policy.

  The v2 route accepts optional `request_id`, `require_idle`, `require_unblocked` and
  [`expected_idle_ready_boundary`](#idle-ready-boundary) fields.
  `request_id` contains 1–128 ASCII letters, digits, dots, underscores or
  hyphens; invalid IDs return `400 invalid-request-id`. `require_idle` is a
  boolean, default false. Malformed JSON/types or other unknown fields return
  `400 invalid-json-body` before dispatch.

  Native Codex `/prompt` (v1) and immediate `/prompt/v2` replies admit
  input during `needs_input` by default. Check `GET /sessions` for
  `data.capabilities.require_unblocked: true` before adding
  `"require_unblocked": true` to an immediate `/prompt/v2` request.
  Omit the field when the capability is absent. An unrecognized field
  returns `400 invalid-json-body`.

  With this opt-in, the daemon checks provider attention after control
  becomes ready and holds the session record lock through the native write.
  Any pending `approval`, `clarification`, `authentication` or `other` event
  in `needs_input` returns `409 agent-blocked`. A running turn alone is
  admitted. If the control wait expires before the consumer takes the lock,
  the queued write is canceled with `409 structured-prompt-unavailable`.
  Both definite refusals produce a `refused` receipt for keyed requests.
  Once the blocking condition clears, retry with a fresh request ID.
  The original ID replays the refusal. With `require_unblocked: true`, a lost
  Codex acknowledgement leaves the receipt `unknown` even if the runtime
  has stopped. An `unknown` outcome after a possible write does not
  authorize a retry with a fresh ID.

  The flag defaults to false. It leaves `require_idle`, Claude pane
  admission and coordination checkpoints unchanged.

  A keyed attempt is scoped to the canonical session ID, exact expected
  incarnation and request ID. The daemon durably claims that key before
  dispatch. Repeating the same text, admission flags and boundary field returns or
  safely confirms the recorded outcome without sending again. Changing any of
  those values returns `409 request-id-conflict`, preserving the original receipt. An in-flight,
  interrupted or incomplete claim returns `unknown`, never authorizing another
  dispatch. This is at-most-once dispatch, not a guarantee of delivery or turn
  completion.

  Every keyed outcome contains this receipt (identifiers are illustrative):

  ```json
  {
    "request_id": "attempt-1",
    "session_id": "session-id",
    "session_incarnation": "launch-id",
    "outcome": "submitted",
    "code": null
  }
  ```

  `outcome` is `submitted`, `command_dispatched`, `refused`, `unknown` or the non-terminal `pending`.
  `code` is null for submitted/command-dispatched, the stable refusal code for
  refused, or `structured-prompt-outcome-unknown` for unknown. A confirmed
  boundary-fenced prompt adds `delivery_kind: "idle_boundary"` to its submitted
  receipt, including when confirmed by lookup.
  A failure is `refused` when nothing reached the provider: `pasted`, `submitted`
  and, for a native refusal, `dispatched` are all explicitly `false`, at any stage.
  A missing or `null` flag proves nothing and the outcome stays `unknown`.
  A submitted receipt may carry `delivery_proof` (`native_ack`, `bridge_ack`,
  `hook_turn`, `queue_sighting` or `transcript_match`) naming what proved the
  delivery; it is absent on other outcomes and on older receipts.

  Successful submitted POSTs retain
  `data.machine`, `data.submitted: true`, `data.session_incarnation` and the
  optional `data.queued: true`, adding `data.receipt`. Observed command UI uses
  the HTTP 200 command-dispatch envelope described below, with `submitted: false`
  and the same receipt identity. Refused/unknown POSTs use
  `ok: false` and place the receipt in `error.details.receipt`. Unknown returns
  HTTP 500 with `error.code: structured-prompt-outcome-unknown`, except for
  guarded dispatch failures described below, which return HTTP 409.

  A Claude prompt that failed before it was pasted is `refused` with the
  original error code, never `unknown`. It was not sent and may be retried. A
  text paste on either route can also be `refused` if Enter was withheld and
  cleanup removed that paste and verified the empty composer. This requires
  explicit evidence of zero Enter attempts, `cleared: true` and
  `remaining_input: "empty"`. A composer that was already empty leaves delivery
  `unknown`, because somebody at the terminal may have submitted the prompt.
  Removing the paste while preserving an owner suffix also leaves the outcome
  `unknown`. An exact retained paste reports `remaining_input: "pasted_text"`.
  Missing or conflicting evidence leaves delivery `unknown`, even after
  successful cleanup following Enter.

  Repeated POST and receipt GET retain the cleanup observation while the
  outcome is `unknown`. An exact transcript match can upgrade the outcome
  to `submitted` without another dispatch. The daemon logs one
  line per non-success keyed attempt with request id, status and error code
  (no prompt text).

  For a submitted Codex prompt, history may include a `prompt_request` object on the
  matching user message. Its `request_id`, `session_id` and
  `session_incarnation` equal the keyed receipt fields. The daemon joins these
  values using the provider's accepted turn identifier; the provider identifier
  itself is not exposed. The association remains stable across receipt lookup
  and history windows. Messages without supported evidence omit the field;
  Claude requests remain unbound pending provider evidence.

  HTTP status alone does not establish non-delivery: clients MUST read `receipt.outcome`
  for keyed attempts and `error.code` for unkeyed attempts. Repeated POSTs
  return the retained status and outcome; an unfinished claim may later resolve
  through lookup when the original request completes.

  A keyed Codex idle-only attempt may retain a private, request-correlated native
  turn acknowledgment when input history is not yet observable. Lookup or a
  matching repeated POST can then make one bounded, read-only confirmation of
  that exact turn and its single matching user input. The runtime, provider
  thread and account binding must still match the retained attempt before and
  after observation. A successful confirmation durably changes that receipt to
  `submitted`; later lookup and POST recover the same outcome without another
  input dispatch. The proof survives daemon restart and is not returned by the
  API. This does not add history waiting to ordinary immediate native input.

  A keyed native dispatch, including a busy reply through the control handle,
  sends a provider-visible client message
  id derived from the dispatch-time session identity (runtime, provider thread,
  account binding) and the request id. Lookup computes the id from the identity
  current at lookup, so a changed runtime, thread or account computes a
  different id and matches nothing. When the acknowledgment was lost and the
  identity is unchanged, lookup or a repeated POST can find that one user message
  by its id, and only if its single text part is exactly the claimed prompt. A
  match changes the receipt to `submitted` without another dispatch. A missing
  row proves nothing and the receipt stays unknown.

  A keyed Claude text attempt captures its provider transcript position under
  the same session lock that fences the paste. After an unknown outcome, lookup
  or a matching repeated POST can confirm one complete user turn appended
  after that position in the same runtime and provider conversation. The
  composed whole turn must match the claimed text exactly. Incomplete,
  ambiguous, or discontinuous transcript evidence leaves the receipt unknown.
  A confirmed turn takes precedence over a queue sighting, produces
  `delivery_proof: "transcript_match"` and binds its history message to the
  request. A later paste with different text does not invalidate that turn.
  The baseline survives daemon restart even if the original result was never
  published. Lookup and replay send no input.

  For a keyed Claude reply starting with `!`, the POST wait, receipt lookup,
  same-key replay and settlement all check for one new
  [shell input row](history-row-classes-v1.md#claude-shell-escape-rows)
  after the dispatch baseline in the same conversation and incarnation.
  Remove exactly one leading `!` from the reply. The input must match the
  remaining command exactly, except that Claude can omit all whitespace
  immediately after `!` when draining a queued command. For example,
  `! echo hello` matches either `<bash-input> echo hello</bash-input>` or
  `<bash-input>echo hello</bash-input>`. If the row retains any leading
  whitespace, it must retain all of it. Internal and trailing whitespace
  must always match.

  A row marked as a human prompt, a hook, a queue entry or shell output
  alone cannot confirm it. A busy session may enqueue the bare command.
  The receipt stays `unknown` until an unambiguous input appears, even
  after a recent Stop. The daemon reserves that row for one request and
  reports `submitted` with `transcript_match` without waiting for output.
  This proves delivery only. The shell history row keeps its display class
  and carries no `prompt_request`.

  Only one request may bind a turn. Lookup and settle check later structured
  attempts in the same runtime, including resends without a request ID and
  attempts already confirmed by a hook. If a later attempt sent identical
  text and its baseline does not show that the turn already existed, the
  earlier request cannot claim that turn. A different subsequent paste or
  daemon restart does not erase the competing attempt.

  Raw terminal input leaves only the current stranded-input record. A
  different paste replaces that record. After that, lookup can mistake a
  raw resend's turn for delivery of an earlier lost request with the same text.

  A matching enqueue between two structured sends can account for a user
  turn after the second send, even if the first wait expired and nobody
  queried the first request. This applies with or without a request ID on
  the first send. A matching user turn before the second dispatch or a
  matching `queued_command` attachment before the candidate turn accounts
  for the earlier message. Later assistant output does not hide that evidence.

  For ordinary prompts an earlier send competes only if the scan finds a
  matching enqueue or the earlier send already has a queue confirmation.
  Missing or unreadable history alone does not block a later direct delivery.
  An interrupted scan cannot prove that a known queue entry drained.
  Each earlier identical shell or slash command needs a distinct input
  before the next dispatch.
  A single input after two identical attempts leaves both ambiguous.
  A row containing `cmd` can belong to either `!cmd` or `! cmd`. If both
  attempts could own it, both stay `unknown`. The same comparison applies
  to unkeyed attempts and the current raw terminal input record.

  While an earlier ordinary prompt could still account for the turn, the later
  request needs independent evidence. A fresh queue sighting can confirm
  the later paste without binding the ambiguous turn. Otherwise the receipt
  stays `unknown`. A reservation held by another attempt also prevents
  the request from binding a turn to that queue record.

  Only one attempt can reserve a given queue record, including during the
  first wait. Lookup and settle can use a saved sighting for that request or a
  fresh matching record while the original paste is still current. A later
  paste ends that window. An enqueue and its delayed attachment with the
  same provider time and text count as one message. The first wait and
  receipt lookup reject queue evidence whose provider time predates the
  paste, even if the attachment was appended later. Lookup and settle
  discard stale entries before comparing the remaining queue records.
  Ambiguous ownership of a visible record leaves the receipt unknown.

  Unknown receipts can include a value-free `confirmation_diagnostic`:
  `native_input_unconfirmed` means a native turn acknowledgment was retained but
  exact input confirmation remains unavailable; `acceptance_unobservable` means
  no recoverable acceptance evidence is available. These values never authorize
  replay. Older receipts may omit this field. Unrelated or ambiguous input,
  another or duplicate client message id, changed identities and attempts that
  sent no id remain unknown. Prompt text is not persisted in receipts or proofs.

  Lookup requires bearer authorization:
  `GET /sessions/{id}/prompt/v2/receipts/{request_id}?expected_session_incarnation=launch-id`.
  A found receipt of any outcome returns HTTP 200:

  ```json
  {
    "schema_version": "cli.agent-session.serve.v1",
    "ok": true,
    "data": {
      "machine": "machine-id",
      "receipt": {
        "request_id": "attempt-1",
        "session_id": "session-id",
        "session_incarnation": "launch-id",
        "outcome": "unknown",
        "code": "structured-prompt-outcome-unknown"
      }
    }
  }
  ```

  An absent key returns HTTP 404 with the same schema, `ok: false` and
  `error.code: prompt-receipt-not-found`. Missing/malformed lookup query returns
  `400 invalid-query`; invalid receipt identifiers return
  `400 invalid-receipt-key`. An older server's absent route does not return the
  typed `prompt-receipt-not-found` code. Neither an unsupported route nor
  not-found after an uncertain POST permits blind replay: the original POST
  may still be entering admission. Invalid receipt identifiers and
  authentication failures are rejected before creating receipts. Storage failure returns
  `prompt-receipt-storage-unavailable`; reconcile with the original key rather
  than assuming non-delivery.

  `require_idle: true` delegates to the CLI guarded send with exact runtime,
  provider idle, no pending provider ingress and an observably empty composer.
  Its existing record lock and pre-dispatch checks fence admission; Codex uses
  native guarded dispatch and Claude uses guarded pane delivery. A positive
  busy or pending-ingress observation before delivery returns HTTP 409 `busy`.
  An owner draft follows saved stale draft admission; a draft that remains
  before delivery returns HTTP 409 `busy`. Unobservable state fails closed with the CLI's stable guard
  code. These external provider/UI observations remain non-atomic, as in
  [guarded send](send-v1.md); a later failure after possible paste or native
  dispatch is `unknown`, even if no submission was confirmed.

  For an agy session, a guarded prompt whose turn ends with only a quota error
  is refused by the CLI guarded send with `agy-quota-exhausted` and
  `details.resets_at` (the RFC 3339 reset time, or null when agy names none).
  This route has no unkeyed agy path: a request without a request ID is
  refused with HTTP 409 `structured-prompt-unsupported` before anything is
  sent. A keyed request reaches the guarded send, and if its turn ends with
  only a quota error the route returns HTTP 409
  `structured-prompt-outcome-unknown`, because the error marks the prompt
  dispatched. The prompt reached the provider, the key stays consumed, and
  nothing is sent again automatically.

  The agy receipt then names the reason in `provider_failure`:

  ```json
  {
    "request_id": "attempt-1",
    "session_id": "session-id",
    "session_incarnation": "launch-id",
    "outcome": "unknown",
    "code": "structured-prompt-outcome-unknown",
    "provider_failure": {
      "code": "agy-quota-exhausted",
      "resets_at": "2026-01-02T03:04:05Z"
    }
  }
  ```

  `provider_failure.code` is `agy-quota-exhausted` with `resets_at` (RFC 3339,
  or null when agy names no reset), or `agy-no-provider-work` without
  `resets_at` when the turn ended without work for another reason. Such a
  receipt is final. An `unknown` receipt without this field can still settle.

  agy can also answer after the request stopped waiting. Lookup, same-key
  replay and settlement then read the
  [late settlement](agy-provider-design.md#late-settlement) of the bridge for
  this exact claim, also after a daemon restart. Provider work makes the
  receipt `submitted`, and a later quota error does not change that. The
  `delivery_proof` is `transcript_match` if the conversation also gained
  exactly one whole user turn with the claimed text, otherwise `bridge_ack`.

  A matching user turn alone never confirms an agy prompt, because agy records
  the input before it knows whether the turn can do work. If the proof of the
  bridge is missing, damaged or not final, the receipt stays `unknown`.

  Owner-typed slash commands on the authenticated v2 conversation route always
  use the existing guarded live TUI composer, including when `require_idle` is
  absent or false. They never enter an app-server model turn. The route pins
  the runtime and provider conversation, requires idle activity and an empty
  composer, and retains account-input authority and submission receipts.
  Leading whitespace is removed before typing the slash command. Provider
  arguments remain subject to the existing single-line/control restrictions.

  A command is recognized by its first whitespace-delimited token: `/name` with
  no further slash. A first token that is a multi-component absolute path, such
  as an uploaded file path with an optional caption, is ordinary prompt text and
  follows the caller's `require_idle` policy; a path as a command argument keeps
  the command guarded. A namespaced `/ns/cmd` name is therefore ordinary text
  too, since no supported provider command has that shape.

  The daemon owns the context-command denylist: Claude refuses `/clear`,
  `/new`, `/reset`, `/resume`, `/branch`, `/teleport`, `/tp`; Codex refuses
  `/new`, `/clear`, `/resume`, `/fork`. An argument does not bypass an exact
  command refusal; bare prefixes that can complete to a listed command also
  refuse. Salon removed its own terminal guard in
  [salon#936](https://github.com/sympoies/salon/pull/936). Refusal returns
  `409 send-context-command-unsupported` with a terminal `refused` receipt and
  directs the owner to the managed session lifecycle.

  All other owner slash commands, including `/model`, `/effort`, `/status`,
  `/compact`, `/cost` and `/permissions`, go to the provider TUI. Managed Codex
  `/login` outside quarantine returns `409 codex-account-login-managed` before
  input: its accounts are broker-managed, and the owner uses the Console account
  switch. Existing
  account-login/logout RPC refusals remain intact; quarantined Codex input keeps
  its `auth-quarantined` refusal. Only the exact authenticated
  Claude owner `/login` command may enter an authentication-quarantined runtime
  as recovery; the quarantine remains until existing recovery observes success.
  Other input, generic send, raw input, notifications and peer/model callers
  retain their quarantine checks. No public owner-origin flag exists.

  When terminal observation leaves a keyed Claude owner command unresolved,
  the POST checks once for a matching transcript row without extending its
  wait. Lookup, same-key replay and settlement use the same proof. One new
  Claude user row with command markup must match the complete slash name
  and arguments as typed into the terminal. The row must have a unique ID
  and belong to the same conversation and runtime incarnation. Literal
  prompt text, queued input and command output alone cannot confirm delivery.

  The daemon checks appends from the position captured before paste. If a
  complete search found no transcript, the file must have been created
  after dispatch. An inconclusive search, uncertain freshness or competing
  attempts leave the receipt `unknown`. Each row can confirm only one request.
  The receipt reports `submitted` with `delivery_proof: "transcript_match"`.
  This confirms delivery only. For example, a `/model` receipt says nothing
  about which model is active.

  A positively observed owner command-UI transition returns HTTP 200 with
  `data.command_dispatched: true`, `data.submitted: false`, and the bound
  receipt below. It is terminal for request replay/lookup, requires no transcript
  echo, and does not mean model input, selected settings or completed login.
  Generic `submitted`, `refused` and `unknown` meanings are unchanged.

  ```json
  {
    "request_id": "command-attempt",
    "session_id": "session-one",
    "session_incarnation": "launch-one",
    "outcome": "command_dispatched",
    "code": null
  }
  ```

  Command-UI recognition currently covers Claude's observed Settings frame
  (Status/Config/Usage/Stats tabs and its cancellation hint) and its `Select
  model` and `Effort` pickers, each a rule with its title directly below and a
  last non-empty cancellation footer. A picker has no further rule or composer
  row below its title; only a numbered option may start with `❯`. Wrapped rows
  are supported: option rows may continue on following rows, and a footer hint
  that wraps may leave a final `· Esc to cancel` row.

  Recognition follows exact guarded input and Enter with identity rechecked. It
  never answers the dialog or repeats Enter into it. The retained native fixtures
  contain original structural rows only (Claude Code 2.1.296, 80 columns
  Haiku, and the `Select model` picker wrapped at 56 columns); omitted body rows
  are not reconstructed. Other models and providers (Codex `/model` is unobserved) are not recognized. Other command
  dialogs, autocomplete menus, a dismissed picker, unreadable panes and ordinary
  prompt dialogs alone leave the outcome `unknown`. A terminal write alone
  never proves command execution. Consumers must accept `command_dispatched`
  in the existing receipt object to render this success.

  Guarded terminal submission retries one swallowed Enter only while its exact paste and all
  guards still hold. A stuck or unverified submission attempts the same bounded,
  identity-fenced cleanup as a post-paste guard failure. These uncertain guarded
  results return HTTP 409 `structured-prompt-outcome-unknown`, including without
  a request ID.

  Keyed receipts retain optional `composer_cleanup` with `cleared`
  (boolean) and `remaining_input` (`empty`, `pasted_text`, `different_text`, or
  `unobservable`). This reports residue without exposing composer contents;
  failed cleanup must not be treated as an empty composer. After any Enter
  attempt the receipt remains `unknown` without delivery proof, the key stays consumed,
  and clients reconcile that key instead of blindly resending. All guarded
  pre-delivery observation refusals return HTTP 409: positive busy observations
  use `busy`; identity, unsupported-observation, timeout and unobservable
  refusals preserve their stable guard code. Guarded dispatch also returns
  HTTP 409 `structured-prompt-outcome-unknown` if its blocking task fails or
  completes without a confirmed submission; these outcomes do not prove
  non-delivery and are never safe refusals.

  A `refused` receipt proves no provider dispatch. Refusals, including
  `busy`, are terminal for that key. After a definite refusal and refreshed
  session state, a client may mint a new attempt ID for the same outbox item.
  Unknown attempts retain their original key and use lookup; clients MUST NOT
  rotate the key or fall back to unkeyed sends. Persist the attempt ID and
  expected incarnation before POST and verify receipt identifiers before
  acknowledging an outbox item.

  Private receipt claims and results use hashed filenames within session
  storage, synced before dispatch and atomically published after completion.
  They contain identifiers, a digest of the payload and fixed outcome metadata.
  For a boundary-fenced request the digest covers the operation, text, idle
  policy and exact boundary token. Only private claim storage retains the token
  for fingerprint verification during reconciliation. A Claude attempt's private
  evidence also holds the positions of the prompt's spaces and newlines (see
  [Settle an unknown receipt](#settle-an-unknown-receipt)). Prompt text and
  provider output are excluded.

  No automatic expiry or pruning is performed: receipts survive daemon restart
  and runtime replacement for the session lifetime. Explicit session deletion
  removes them; archive also ends the managed session and deletes its receipts.
  Lookup can read a historical incarnation even after replacement.

  For an already resumed Codex runtime whose terminal path reports local
  JSON-RPC `-32001` busy, the error alone does not prove rejection before
  provider acceptance: the same response can be emitted while an earlier
  request is already pending. Current proxies add `error.data.reason` from a
  closed vocabulary without user-controlled or identifying values while
  preserving the stable code and message. The current values are
  `turn_already_pending`, `account_mutation_forbidden`, `account_not_ready`,
  `turn_request_invalid`, `turn_gate_open_failed`, `turn_gate_busy`,
  `manual_marker_thread_mismatch`, `manual_marker_replaced`,
  `manual_marker_invalid`, `manual_ack_failed`, `runtime_identity_missing`,
  `manual_cancellation_busy`, `runtime_changed`, and
  `account_authority_unavailable`.

  Older proxies may omit `data.reason`, and
  clients MUST tolerate an absent or unknown reason while retaining the stable
  code/message fallback. Current proxies also add `error.data.retryable`
  (boolean), `error.data.next_action` (string), and
  `error.data.recovery` (an object with `outcome: "not_forwarded"`). These fields
  contain the following fixed values:

  | `data.reason` | `data.retryable` | `data.next_action` |
  | --- | --- | --- |
  | `turn_gate_busy` | `true` | `retry-request-after-state-change` |
  | `manual_cancellation_busy` with a persisted cause receipt | `true` | `retry-request` |
  | `account_authority_unavailable` with cause code `session-record-lock-timeout` and a persisted receipt | `true` | `retry-request` |
  | Other authority failures, missing receipts, `turn_already_pending`, and all other current reasons | `false` | `inspect-session-state` |

  `not_forwarded` describes only the frame rejected by this proxy response. It
  does not establish that an earlier request, including an earlier request with
  the same JSON-RPC ID, was never forwarded or accepted by the provider.
  `retryable: true` classifies this rejection as transient state contention;
  it does not authorize automatic replay. All next actions require the
  refresh/inspection and exact-incarnation recovery rules below. Clients MUST
  tolerate absent or unknown recovery fields from older proxies and preserve
  the stable code/message fallback and no-blind-replay behavior.

  Authority failures add a bounded `data.cause` with `operation`, `stage`, stable
  `code`, binding `binding_state` and `binding_revision`, and `receipt_written`. A private
  lifecycle receipt is persisted before cleanup, keyed to the exact session
  runtime and containing no account name, credential, provider output, or local
  path. Immediate cancellation retries only explicit record-lock `Busy`
  outcomes, at most three attempts. The timed cancellation path uses one
  six-second contention budget; other causes are returned without replay.

  A durably bound exact-runtime account remains valid in a detached tmux scope without inheriting the
  daemon's broker command; the broker is still mandatory for binding and account mutation. A client MUST
  first refresh `GET /sessions` and inspect provider-visible activity/output. While a turn is in
  progress, the continuation appears accepted, or non-delivery cannot be established, the client waits
  and MUST NOT submit it again. Only after establishing that no provider turn remains in progress and the
  continuation was not accepted may the client bind one explicit recovery request to the exact current
  `session_incarnation` and submit through `prompt/v2`.

  The incarnation fence prevents submission to a replacement runtime; unkeyed requests do not deduplicate
  two submissions within one incarnation. Clients MUST NOT automatically replay an arbitrary failed
  terminal send through this route because transport and busy failures can leave provider-delivery
  outcome unknown. Incarnation conflict and outcome-unknown handling retain the rules above.

## Guarded live draft clear

`POST /sessions/{id}/draft-clear/v1` requires bearer authentication. For
example, to clear the exact three characters `abc` seen in the live buffer,
send this JSON object with the observed launch incarnation and a fresh ID.

```json
{
  "expected_session_incarnation": "launch-1",
  "request_id": "clear-1",
  "expected_draft_sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
  "keys": ["backspace"]
}
```

All four fields are required. The incarnation is nonblank and at most 128
bytes. The request ID uses 1–128 ASCII letters, digits, dots, hyphens or
underscores. Hash the exact logical one-line draft as UTF-8 with SHA-256,
including spaces, and encode it as 64 lowercase hexadecimal digits. The only
selector is exactly `["backspace"]`. Text, overrides, extra fields, Ctrl+C,
Enter and other key sequences are invalid (HTTP 400). The server chooses the
navigation keys and sends at most one deletion command for up to 64 characters.

Claude renders unstyled trailing ASCII spaces like terminal padding. The
server cannot observe those spaces. For a draft ending in a space after
visible text, hashing the full draft yields HTTP 409 `draft-changed`.
Hashing just the visible text can start navigation, then fail the cursor
check and return HTTP 500 `unknown` without deleting anything. A draft of
only spaces looks empty and returns HTTP 200 `cleared` without input.
Even with `composer_empty: true`, those spaces can remain in the composer.

The server resolves the session and holds the same record lock as `prompt/v2`
through admission, editing and bounded readback. It checks the launch, live pane,
input permission, positive Claude or Codex idle evidence, pending provider events
and attention again before input. An observed empty composer succeeds without
input regardless of the valid hash. A different draft returns `draft-changed`
before any key. Ambiguous, wrapped or placeholder content cannot authorize
deletion. The server proves the cursor endpoint and rechecks the exact draft
before Backspace. Human edits and redraws can race the final terminal read.
This operation never submits input or discards a saved draft. Raw `/send`
keeps its own input rules.

HTTP 200 returns `data.receipt` in the serve envelope. An example receipt is

```json
{"session_id":"example","session_incarnation":"launch-1","request_id":"clear-1","outcome":"cleared","code":"cleared","composer_empty":true}
```

A keyed error carries the same fields in `error.details.receipt`. HTTP 409
`refused` means no input was sent. Codes include `session-incarnation-conflict`,
`agent-blocked`, `send-session-not-idle`, `send-provider-event-pending`,
`send-idle-unobservable`, `composer-unobservable`, `draft-too-long` and
`draft-changed`. After possible input, even navigation alone, a failed check
stops the edit and returns HTTP 500 `unknown`. A missing durable result also
means `unknown`.

The final composer read determines `composer_empty`.
An empty composer gives `true`, subject to the Claude limit above, and
remaining text gives `false`. If the composer becomes empty at a pre-input
recheck, the refusal can carry `draft-changed` and `true`. A failed recheck
gives `composer-unobservable` and `null` before input. Unverified or
unavailable evidence always gives `null`. Responses omit draft content and
its hash.

The durable key combines canonical session ID, expected incarnation and request
ID in a separate namespace from prompt receipts. A claim precedes all input.
Repeat the identical POST to read the original result after a disconnect or
restart. A different fingerprint, including a changed draft hash, returns
HTTP 409 `request-id-conflict`. A claim without a result stays consumed.
Never repeat an uncertain edit with a new ID. Inspect the live session first.
After a definite refusal, resolve its cause and use a fresh ID for a new attempt.

## Explicit resume

`POST /sessions/{id}/resume` and `agent-session resume <id>` wait up to five
seconds after relaunch for the new Claude or Codex runtime to pass the
same readiness check as restart. Launch and transport time are additional.
A successful response keeps the existing session shape. An already running
session returns immediately without a new readiness check. The agy bridge
keeps its own launch check.

If readiness fails, the CLI exits 1 and the HTTP endpoint returns 500.
Both return `error.code` of `resume-not-ready`. The error message explains
the failure and `error.details` contains `id`, `outcome` and `cause`.

| Outcome | Cause | What to do |
| --- | --- | --- |
| `relaunch-exited` | `provider-exited` | The provider exited before readiness. Inspect the stopped session and its logs. |
| `not-ready` | Last readiness refusal, `ready-timeout` or a session verification error | Resume leaves the runtime alone. Inspect it before retrying. |

The request waits for this result. A client timeout does not cancel the
operation or its lifecycle journal entry. Refresh the session after a
disconnect to check its current state.

## Managed agy shell execution

Check each running session's `capabilities` array for `agy_shell_v1`.
If the array or entry is absent, keep the draft and refuse locally.
For explicit owner shell input only, use the machine bearer and
`POST /sessions/{id}/shell/v1` with exactly these fields.

```json
{
  "text": "! echo hello",
  "expected_session_incarnation": "launch-id",
  "request_id": "shell-attempt-1"
}
```

The same receipt key as a prompt binds the canonical session, expected
incarnation and request ID. Reuse the same key and exact text on a retry.
Changing the text or switching between shell and prompt with this key returns
HTTP 409 `request-id-conflict`. Authentication, malformed JSON, extra fields
and invalid or missing keys fail before a claim. Never retry as a prompt.

The daemon fingerprints the original text and removes the leading `!` and
one ASCII space. The remaining script must be nonblank. Text is limited to 16 KiB and its JSON string
to 32 KiB. The server rejects DEL and C0 controls except LF. The fixed shell is
`/bin/sh -c` with closed input, a cleared environment and `PATH=/usr/bin:/bin`.
The working directory is the verified session workspace. Commands have the
local session owner's filesystem permissions. A working directory is not a
sandbox. The request cannot select a directory, interpreter or environment.

If busy, record input once and wait up to five minutes to run **after the
active turn**. Each command needs an exclusive idle reservation. No prompt or
wake may begin during execution. After 30 seconds the daemon kills the process
group and reaps the child. Authenticated [history](serve-history-v1.md)
contains separate `shell_command` input and output rows. Input can precede
output by a turn. A queued shell input row can stay without an output row
when a later refusal, such as `agy-shell-wait-timeout`, prevents execution.
The receipt says whether the command ran. Each output stream keeps up to 65,536 Unicode scalars.
`truncated` indicates a cut stream or timeout. No command text or output
appears in receipts. A shell request never creates a model turn.

Use `GET /sessions/{id}/prompt/v2/receipts/{request_id}?expected_session_incarnation={launch-id}`
to recover `data.receipt` after a disconnect or pending response. The receipt
fields are `session_id`, `session_incarnation`, `request_id`, `outcome` and
`code`. The POST uses the following outcomes.

| HTTP | Receipt outcome | Meaning |
| --- | --- | --- |
| 202 | `pending` | `data.pending: true`, `data.submitted: false`. Poll for the same attempt. |
| 200 | `command_dispatched` | `data.command_dispatched: true`, `data.submitted: false`. A nonzero exit still counts as dispatch. |
| 400, 409 or 429 | `refused` | No child started. The reason is in `error.code` and `error.details.receipt.code`. |
| 500 | `unknown` | `structured-prompt-outcome-unknown`. The key is consumed. Execution may have happened. Check the same receipt again. Never automatically issue a new key. |

Successful and pending POSTs place the receipt in `data.receipt`. Failures
place it in `error.details.receipt`. Provider messages cannot confirm shell
execution. A restart abandons a durable wait. Loss of a result after the
dispatch fence leaves an uncertain claim consumed.

| Refusal code | Reason |
| --- | --- |
| `invalid-shell-command` | Missing prefix, empty, unsafe or oversized script (400). |
| `prompt-attempts-saturated` | Eight active attempts already occupy this session (429). |
| `session-incarnation-conflict` | Expected launch missing or replaced, or queued binding changed. |
| `agy-shell-unsupported` | Target lacks a managed agy runtime or conversation. |
| `agy-shell-input-blocked` | Input, quarantine or restart guard denied the request. |
| `session-not-running` | The session is stopped. |
| `agy-shell-unavailable` | Session lock, identity, wait marker or bridge reservation unavailable. |
| `agy-shell-workspace-unavailable` | Workspace or configuration verification failed. |
| `agy-shell-history-unavailable` | The private input event could not be recorded. |
| `agy-shell-wait-timeout` | No exclusive idle slot before the wait deadline. |
| `prompt-attempt-abandoned` | Restart or interrupted wait prevented dispatch. |
| `agy-shell-spawn-failed` | The local shell could not start. |

Refusals default to HTTP 409 unless marked otherwise.

## Managed Codex shell execution

A managed Codex session uses the same route, request fields, bearer, text
rules, receipt key and outcomes as agy. Check the session's `capabilities` in
`GET /sessions` for `codex_shell_v1`. If it is absent, keep the draft and refuse
locally. The daemon never falls back to a prompt, a paste or a local shell.

The daemon sends one `thread/shellCommand` request to the attached thread on its
control connection. Codex runs the script, as it does for `!cmd` typed in its
terminal. The daemon requires Codex 0.177.3 or later. It reads the version that
the running app-server reports, not the version of the installed CLI. A
prerelease or unreadable version has no support.

|                       | Codex                                                                                                                              | agy                                                       |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------- |
| Access                | **Unsandboxed, with the full access of the Codex process.** The thread sandbox and approval policy do not apply.                   | Local session owner's filesystem permissions, no sandbox. |
| Shell and environment | The thread's shell as a login shell (for example `/bin/zsh -lc`), the thread's directory and the environment of the Codex process. | `/bin/sh -c`, session workspace, cleared environment.     |
| Session is busy       | Runs at once, inside the active turn.                                                                                              | Waits up to five minutes for the turn to end.             |
| Time limit            | Codex default, one hour. Interrupting the session stops a command that runs while the session is idle.                             | 30 seconds.                                               |
| HTTP 200 means        | Codex accepted the command. It can still be running, and its exit code and output are only in history.                             | The command ended.                                        |

Anyone with the machine bearer can therefore run any command as the Codex
process user, also in a session with a read-only sandbox. No session capability
token, mailbox message or unauthenticated route reaches this request.

An idle command makes no model request. Codex reports it as a turn that holds
only the command. A busy command starts no turn either. Codex adds its output to
the running turn, so that turn can make one more model request to read it.
Codex writes the command and its output to the transcript, which gives one
[`shell_command` row pair](history-row-classes-v1.md#codex-shell-escape-rows).

There is no `pending` outcome. An `unknown` receipt means that Codex may have run
the command. No history or settlement evidence resolves it, and the daemon never
sends it again. `invalid-shell-command`, `prompt-attempts-saturated`,
`session-incarnation-conflict` and `session-not-running` have the meaning above.
The other refusals prove that no command ran:

| Refusal code | Reason |
| --- | --- |
| `codex-shell-unsupported` | Not a managed app-server session, or its running version is not supported. |
| `codex-shell-unavailable` | Session state, the control connection, the attached thread or a lock is not available. |
| `codex-shell-input-blocked` | A conversation clear, restart, account or authentication guard owns session input. |
| `codex-shell-rejected` | Codex refused the request before it started a shell. |

## Settle an unknown receipt

Call `POST /sessions/{id}/prompt/v2/{request_id}/settle?expected_session_incarnation=launch-id`
with write authorization and the original request ID. The daemon resolves the
canonical session ID and checks the active incarnation under the session
lock before acting on the claim. A stale incarnation returns HTTP 409
`session-incarnation-conflict`. Receipt GET still reads historical attempts.

Settlement first reconciles the durable claim. It returns existing submitted,
command-dispatched, refused or pending outcomes. Claude shell replies and
owner slash commands never get a recovery Enter. For an ordinary unknown
Claude attempt, an exact observation of the original owned composer and an unchanged turn
baseline permit one recovery Enter. The daemon consumes that opportunity before
writing the key and waits for provider acknowledgement. Repeated calls and
daemon restarts use the same claim. A foreign draft returns HTTP 409
`composer-not-empty` with an unknown receipt and leaves the draft in place.

Claude renders trailing ASCII spaces as pane padding, and draws its own row
breaks in a long or multi-line draft. Those breaks cannot be told apart from
breaks a person typed, so settlement sends a key only when the visible rows
read literally as the prompt.

For any other draft it rebuilds a reading from the recorded positions of the
prompt's spaces and newlines. A draft whose reading matches both the claim
digest and the digest of the owned input may be the prompt's own wrap: no key
is sent, the receipt stays unknown, and such a draft is not recovered
([#5220](https://github.com/sympoies/nils-cli/issues/5220)). The attempt
records keep those positions and digests, not the prompt text.

Positions are recorded for prompts of up to 4,096 characters. A draft of
several rows without them, and a draft shown as a paste marker, stay unknown
too. `composer-not-empty` means that the visible draft does not read as the
recorded prompt.

An empty input channel can establish non-delivery after at least 30 seconds
of verified continuous idle, with no delivery proof or queue sighting and
complete provider observations. Claude shell input and output rows count as
activity when assessing non-delivery. The daemon records a refused receipt with
HTTP 409 `prompt-not-delivered`. Missing or contradictory observations keep the
outcome unknown. This can resolve an attempt that stayed unknown at send time
because Enter was pressed or cleanup found the composer already empty. The
settled receipt carries no `composer_cleanup`. Codex and agy only reconcile or
assess non-delivery. An agy prompt that the bridge may have written is never
refused as not delivered. Only the proof of the bridge settles it. Settlement performs no new paste, provider prompt dispatch
or owner command.

## Idle-ready boundary

A queue client uses the session list's `idle_ready_boundary.token` and exact
`session_incarnation` with a fresh `request_id` and `require_idle: true`.
Send the token as the `expected_idle_ready_boundary` string on
`POST /sessions/{id}/prompt/v2`. Tokens have canonical lowercase, hyphenated
UUIDv4 syntax and are opaque to consumers. An invalid token, including null, or
a boundary supplied without the required guard and key returns HTTP 400
`invalid-idle-ready-boundary` before a claim is created. Boundary attempts
accept literal prompt text. Absolute paths and namespaced slash tokens are
literal text under the existing owner-command classifier. A recognized owner
command receives HTTP 409 `idle-boundary-command-unsupported`.

A new key enters the existing session-record lock and, for native Codex, the
account mutation gate. A spent or superseded boundary returns HTTP 409
`stale-idle-ready-boundary` even if the earlier attempt is now working. An
available boundary requires current provider idle, no pending ingress or
attention, authorized runtime and account control, and a verified empty
composer. The daemon compares the provider watermark under the same lock and
syncs consumption before the first paste or native dispatch. Terminal input
holds the ingress fence from consumption through paste. A positive busy or
draft observation gives `busy`. Incarnation mismatch uses
`session-incarnation-conflict`. Any post-input ambiguity retains the original
key and returns `unknown`.

A terminal `refused` receipt from the admission path attests no pane paste
and no provider dispatch. The same key and payload recover the original
receipt or its existing read-only reconciliation through POST and receipt
GET. Adding, removing or changing the token under that key conflicts.
After a terminal refusal, a client may retry with a fresh request ID and a
freshly observed boundary. After an uncertain result, use the original key
and receipt lookup. The daemon never rearms the spent boundary until it
proves a later idle period for the same incarnation.

Edges forwarding keyed prompts must forward the token unchanged and preserve
the existing session, incarnation, and request identifiers. They must carry
`receipt.outcome`, the refusal `receipt.code`, and the confirmed
`receipt.delivery_kind` on POST and receipt GET. Queue consumers must keep the
boundary bound to the exact attempt and use the current observation's
capability and token when scheduling another queued item. Plain
`require_idle` requests continue to use guarded idle admission.
