# Session Lineage And Work V2

## Status and ownership

- Status: implementation contract for `agent-session` session lineage and
  work references.
- Schema: `agent-session.session-lineage.v2` for the `lineage` object; `work`
  is an unversioned member of `agent-session.session.v1`.
- Owner: `nils-agent-session`.
- Compatibility: a record whose `lineage` is not v2 does not load. The one-time
  [`lineage migrate`](#migration) converts v1 records; see its
  [rollout order](#rollout-order). A record created before lineage
  existed has no `lineage` and still loads.
- Design: sympoies/nils-cli#2032, sections 1 and 2, and its role amendment;
  the single mutable parent of sympoies/nils-cli#4836.

Every managed session records **which session is responsible for it now**
(`lineage.parent`), **which session started it** (`lineage.opener`), and
**which program and issues it works on** (`work`). Readers such as
`agent-session list`, the serve session view, the session board, and
dispatchers read them from the shared record instead of keeping their own
registries.

Lineage describes session relationships and grants no general session access.
The authenticated [title-writer rule](session-display-metadata-v1.md#managed-cli-title-writers)
uses the parent and the derived root for title updates only.
Knowing a selector or relationship does not authenticate the writer.

## Session references

A reference to a session carries `(machine, session_id, session_created_at)`:

```json
{"machine": "host-a", "session_id": "85a7…", "session_created_at": "2026-10-01T05:25:45.981481421Z"}
```

- **Identity is `(session_id, session_created_at)`.** Two references name the
  same session only when both match. A session that comes back under an old id
  with a new creation time, as a history resume does, is a different session:
  it is not the parent, root or owner its id used to name.
- `machine` is a location hint, never part of a match. It is the label of the
  machine the session runs on, resolved the same way the board and `list`
  resolve it: `serve --machine`, then `AGENT_SESSION_MACHINE`, then `--host` /
  `AGENT_SESSION_HOST`, then the short hostname. On a console start it is the
  caller daemon's federation machine.
- A start inside a managed session labels the parent reference and the child
  with the parent's own `lineage.machine`, the label the parent's creator used,
  even when `serve --machine` differs from the hostname. Only a parent without
  lineage falls back to the starting process's label.
- A `parent` or `opener` reference may also carry `session_incarnation`, the
  runtime's `launch_id` when it was recorded. It is kept for audit only and
  never takes part in a match, so a parent that restarts or switches accounts
  (same id, new `launch_id`) keeps its children.

## `lineage`

```json
"lineage": {
  "schema_version": "agent-session.session-lineage.v2",
  "machine": "host-b",
  "opener": {"machine": "host-a", "session_id": "85a7…", "session_created_at": "…", "session_incarnation": "…"},
  "parent": {"machine": "host-a", "session_id": "9c2e…", "session_created_at": "…", "session_incarnation": "…"},
  "parent_revision": 1,
  "starter": {"kind": "session", "via": "console"},
  "budget": null
}
```

| Field | Meaning |
| --- | --- |
| `machine` | The label of the machine this session runs on, as its creator resolved it. |
| `opener` | The managed session that ran the start, or `null` for a console, operator or HTTP start. Written once; nothing changes it. |
| `parent` | The session responsible for this one now, or `null` for a root. A start sets it to the opener; only a [parent change](#changing-the-parent) moves it. |
| `parent_revision` | `0` when created; incremented by every parent change. The compare-and-set fence of a parent change. |
| `starter.kind` | `session` (started from inside a managed session), `console` (a browser create in Agent Console), or `operator` (a shell or HTTP caller with no managed parent, and every intentional new root). |
| `starter.via` | `cli`, `console` (relayed through Agent Console), or `http` (a direct `POST /sessions`). |
| `budget` | Reserved for the subtree budget of the admission contract; always `null`. |

A session with `starter.kind` `session` always has an opener; a `console` or
`operator` session never does.

### Derived root and depth

Root and depth are not stored. A reader walks parents: from a session, follow
`parent` to the local record with the same `(session_id, session_created_at)`,
and repeat. The walk ends at a `null` parent, at a reference that does not
resolve on this machine (a session on another machine, or one that is gone or
was replaced under its id), or after 64 steps, so a cycle on disk cannot hang
a reader.

- **Depth** is the number of references walked; `0` for a root.
- **Root** is the last reference walked, or the session itself when it has no
  parent. When an ancestor's record is gone, the root is the topmost ancestor
  this machine can still reach.

The 64-deep limit is checked on the machine that starts or moves a session,
over the chain that machine can walk. A chain that crosses machines is not
bounded as a whole: each machine counts only its own part, so a chain that
alternates between machines can grow past 64. Readers stay safe because every
walk stops after 64 steps. Checking a chain across machines belongs to the
aggregator that sees every machine (the federated board) before it changes a
parent.

Mailbox sender relations follow the same walk: a sender is an `ancestor` only
when the walk reaches it, so a remote session two or more hops up is a `peer`.

### Plain CLI start and run

`agent-session start` and `agent-session run`:

1. Outside a managed session (`AGENT_SESSION_ID` unset), or with
   `start --no-parent`, the new session is a root with
   `starter {"kind": "operator", "via": "cli"}`.
2. Inside a managed session, the command resolves `AGENT_SESSION_ID` in its
   own state directory and requires `AGENT_SESSION_RUNTIME_ID` to equal that
   session's current `launch_id`. On success the caller is both the opener and
   the parent, and `starter {"kind": "session", "via": "cli"}`.
3. When the id does not resolve (for example after `ssh` to another host, or
   with a foreign state directory) or the runtime id does not match, the
   command never guesses. It records an operator root and prints one line to
   stderr: `warning: AGENT_SESSION_ID <id> … starting a new root session
   without a parent`. The JSON on stdout is unchanged.

A start whose parent's derived depth is already 64 fails with
`lineage-depth-exceeded` before anything is created.

### Naming a parent at start

`start --parent <SESSION>` names the new session's parent instead of the
calling session. A parent on another machine is named with `--parent-machine`
and `--parent-created-at` together. `--parent` conflicts with `--no-parent`.

- An operator (no `AGENT_SESSION_ID`) may name any parent. The new session has
  that parent, `opener: null` and `starter {"kind": "operator", "via": "cli"}`;
  it does not inherit the parent's work.
- Inside a managed session a start may name only that session itself, which
  is what its start records anyway. Naming any other session fails with
  `lineage-set-parent-forbidden` before anything is created. The same rule
  applies to `start --via-console --parent`.
- `--role` is checked against the final parent: a coordinator still needs a
  root (`role-requires-root`).
- A service console start may name a parent too; see
  [the service console start](session-coordination-v1.md).

### Serve create

`POST /sessions` accepts an optional `lineage` object, the caller's statement of
who started the session. The daemon bearer is already trusted, so the daemon
stores it after validating its shape:

```json
{
  "schema_version": "agent-session.session-lineage.v2",
  "opener": {"machine": "…", "session_id": "…", "session_created_at": "…", "session_incarnation": "…"},
  "parent": {"machine": "…", "session_id": "…", "session_created_at": "…", "session_incarnation": "…"},
  "starter": {"kind": "session", "via": "console"}
}
```

- `schema_version` is optional; when present it must be
  `agent-session.session-lineage.v2`.
- A `session` start names its `opener`, and `parent` equal to it. A `console`
  or `operator` start names no opener, and may name a `parent` that an operator
  or service chose.
- `machine` is 1 to 64 printable ASCII bytes, `session_id` a valid session id,
  `session_created_at` an RFC 3339 timestamp, and `session_incarnation` 1 to
  128 printable ASCII bytes.
- Unknown keys (including the v1 `root` and `depth`), an unknown
  `starter.kind` or `starter.via`, or an inconsistent shape fail with HTTP 400
  `lineage-invalid` before anything is created. The sender enforces the depth
  limit, because the target daemon cannot walk a remote chain.
- Without `lineage` the session is a root with
  `starter {"kind": "operator", "via": "http"}`.
- The stored lineage starts with `parent_revision: 0`.

The create response's `session` echoes the stored `lineage` and `work`. A
caller that sent `lineage` and gets no `session.lineage` back is talking to a
daemon older than this contract.

### Console starts

`agent-session start --via-console` relays through the caller's daemon (see
[Owned child sessions](session-coordination-v1.md#owned-child-sessions-v1)).
The daemon route has already authenticated the caller's exact incarnation, so
it computes the child's lineage from the caller's own record:

- By default the caller is the opener and the parent:
  `(federation machine, caller id, caller created_at, caller launch_id)`, the
  depth limit as for a CLI start, and
  `starter {"kind": "session", "via": "console"}`.
- With `--no-parent` the child is a new root:
  `opener: null, parent: null, starter {"kind": "operator", "via": "console"}`.

The daemon puts the result in the relayed `session` object as `lineage`, in the
create-body shape above, together with the resolved `work`. A `lineage` or
`work` the caller put in `session` itself is replaced. The aggregator checks
`lineage.parent` against `(relay machine, source_session_id,
source_incarnation)` and forwards both members in the target daemon's
`POST /sessions` body. An aggregator that predates this contract drops unknown
`session` members, so the child is then created as an HTTP operator root and
the aggregator's own dispatcher mark stays the only parent link.

## Resume

A session that resumes another keeps its parent, its opener and its role.

- **History resume.** Archiving a session records its `opener`, `parent` and
  `role` in the history archive (`lineage {opener, parent}` and `role`). A
  history resume restores them on the new record, with
  `starter {"kind": "operator", "via": "http"}`. The new record has a new
  `created_at`, so it is a different session from the one archived: the
  children of the archived session are not moved to it. A coordinator role
  with a parent fails with `role-requires-root`.
- **Resume-move.** The moved session keeps the source's opener, parent and
  role, with `starter {"kind": "operator", "via": "cli"}`, on the CLI start and
  on a Console-relayed move.
  - `resume-move export` reads the stopped source session's
    `lineage {opener, parent, role}` under the source locks and signs it into
    the stop proof. Every proof carries the member, all `null` for a root
    without an opener or role.
  - The destination reads it only from the verified proof. It validates the
    references and the role and applies the coordinator rule before the writer
    is admitted, so an unusable lineage refuses the start and the move stays
    abortable.
  - A start with `--move-id` may not pass `--parent`, `--no-parent`, `--role`,
    `--forge-initiator` or `--attest-role` (`resume-move-lineage-from-source`), on the
    destination-local start and on `--via-console` alike; its work flags and
    launch origin still apply.
  - Both hosts must run a version with the member: a new destination refuses a
    proof without it, and an older destination refuses a proof with it.

## Changing the parent

The proposed [domain handover](domain-handover-v1.md) adds a scoped form
for the current coordinator. Verify successor readiness and predecessor
stop, transfer mail, then move each direct child with its current revision.
Use the remote parent's own daemon for runtime evidence. Transfer again to
collect late mail and admitted replies addressed to the stopped predecessor.
Rollback stops the successor, resumes the predecessor, returns unread mail
once and returns only children recorded as moved and still eligible.
The ordinary forms below keep their existing permissions.

When [lifecycle enforcement](lifecycle-decisions-v1.md#native-writes) is
enabled, append `--request-id KEY` to each invocation. Retry with exactly
the same key and revision. A transfer uses the child's session ID as its
`work_id`, even if its issues change. A clear uses `ClearParent` and has no
successor. Neither changes the opener, role, origin or work.

Authenticated HTTP clients use `POST /sessions/{id}/lineage/parent/v1`.
Send a JSON object with all six fields, including an explicit `parent`.
Set it to null to clear or supply a [session reference](#session-references).
The target's creation timestamp and launch ID must match exactly. Include
its positive runtime generation and the current unsigned parent revision.
The server resolves the successor's runtime locally. A remote reference
without trusted runtime evidence cannot authorize a transfer.

```json
{
  "request_id": "move:42",
  "expected_created_at": "2026-01-01T00:00:00Z",
  "expected_session_incarnation": "launch-1",
  "expected_runtime_generation": 1,
  "if_revision": 0,
  "parent": null
}
```

The success envelope contains `data.session_id` and `data.lineage`. Malformed
requests return 400, failed authentication or permission returns 401 or 403,
a conflict or uncertain effect returns 409 and unavailable evidence
returns 503. The native mutation lock serializes changes with child creation and
parent removal. Placement, role, depth, cycle, permission and revision checks
run again before persistence.

`parent` is the only lineage fact that changes. A successor that takes over a
session, for example a new dispatcher taking its predecessor's open children,
becomes its parent; `opener` keeps who started the session.

```bash
agent-session lineage set-parent <CHILD> --parent <SESSION> --if-revision N
agent-session lineage set-parent <CHILD> --parent <SESSION> --parent-machine <MACHINE> --parent-created-at <TIMESTAMP> --if-revision N
agent-session lineage set-parent <CHILD> --clear --if-revision N
```

- The command runs on the child's machine and changes only the child's record,
  under its record lock. A child without lineage fails with `lineage-invalid`.
- `--parent` names a session in this state directory, recorded with its exact
  identity, its own `lineage.machine` label, and its current incarnation. A
  parent on another machine is named with `--parent-machine` and
  `--parent-created-at` together; either one alone is a usage error, because
  a remote creation time cannot be looked up locally.
- `--clear` sets the parent to `null`: the child becomes a root.
- `--if-revision` is required: the child's current `parent_revision`. Any other
  value fails with `lineage-revision-conflict` and `details.current_revision`.
  Each change increments `parent_revision`.
- **Who may call it.** An operator, outside any managed session, may change
  any parent. A managed session (`AGENT_SESSION_ID` set) authenticates with its
  capability (`coordination-unauthorized` otherwise) and may change only the
  parent of a session whose current parent it is, matched by
  `(session_id, session_created_at)`; it may hand the session to another
  parent or clear it. Anything else fails with `lineage-set-parent-forbidden`,
  so a root is re-parented by an operator only. The rule is checked before the
  record lock and again under it.
- **Coordinators.** A `coordinator` never has a parent: naming one for it
  fails with `role-requires-root`. A `domain-coordinator` follows the
  [operator rules](../runbooks/operator-rules.md), as a start does.
- **Cycles.** When the new parent is local, the command follows parents up
  from it through this state directory (at most 64 hops) and fails with
  `lineage-invalid` if it reaches the child, including the child itself. A
  remote parent ends the walk.
- **Depth.** The new parent's derived depth, plus one for the child, plus the
  height of the child's local descendants must stay at most 64; otherwise the
  change fails with `lineage-depth-exceeded`. A parent that does not resolve
  on this machine counts as a root.
- The cycle and depth checks read other records without their locks, so two
  concurrent changes on different records can still race into a cycle; every
  parent walk stops after 64 steps, so a reader never hangs.
- The result (`cli.agent-session.lineage-set-parent.v1`) carries `session_id`
  and the new `lineage`.

## Migration

```bash
agent-session lineage migrate --dry-run [--format json]
agent-session lineage migrate [--format json]
```

`--dry-run` reports how every record in this state directory converts from v1
to v2, and writes nothing. The command reads raw session JSON, because a v1
record no longer loads, and is the only reader of the v1 shape. Each v1 record
converts as:

- `parent := lineage_adoption.adopted_by ?? lineage.parent`;
- `opener := lineage.parent`;
- `parent_revision := lineage_adoption.revision`, or `0` without an adoption;
- `root`, `depth` and `lineage_adoption` are removed, and `schema_version`
  becomes `agent-session.session-lineage.v2`.

The result (`cli.agent-session.lineage-migrate.v1`) carries:

| Field | Meaning |
| --- | --- |
| `dry_run` | Whether nothing was written. |
| `backup_dir` | Where the original files were copied, or `null` when nothing was written. |
| `migrated` | `{session_id, parent, opener, parent_revision}` per converted record, by session id. |
| `unchanged` | Session ids already v2, or without lineage. |
| `skipped` | `{session_id, reason}` per record that cannot convert: `unreadable`, `unknown-lineage-schema`, `adoption-without-lineage` (an adoption on a record created before lineage existed), or `invalid-record`. A skipped record is left as it is. |
| `violations` | `{session_id, rule}` per rule the converted state breaks: `role-requires-root` (a coordinator or domain coordinator with a parent) and `parent-cycle` (a local parent chain that returns to the session). Violations are reported, never repaired. |
| `closed_ledger_migrated` | How many retained records of the [closed-session ledger](session-board-v1.md) carry the v1 board lineage projection. Each converts as `parent := effective_parent ?? parent`, `opener := parent`, `parent_revision := 0` (the adoption revision was never projected), with `effective_parent`, `root` and `depth` removed. |

Without `--dry-run` the command converts the records:

1. It first copies every record it will change, byte for byte, to
   `<state>/lineage-migrate-backup/<UTC time>/sessions/<id>/session.json`
   (directories `0700`, files `0600`). If any copy fails, it stops with
   `lineage-migrate-backup-failed` before writing anything. Backups are never
   removed automatically.
2. It then rewrites each record under its record lock. A record whose bytes
   changed after it was backed up is left as it is and reported in `skipped`
   as `changed-during-migration`.
3. It copies the closed-session ledger to `<backup>/board/closed-ledger.json`
   and converts its retained records, both under the ledger lock.

The command exits with `lineage-migrate-incomplete` (data class, exit 65), with
the full result in `details`, when any record is skipped as
`unknown-lineage-schema`, `invalid-record` or `changed-during-migration`:
those records still do not load. `unreadable` and `adoption-without-lineage`
records are reported but do not fail the run, because neither blocks loading
the records it converted.

A second run finds every record already v2 and changes nothing: `migrated` is
empty, `closed_ledger_migrated` is `0`, and `backup_dir` is `null`. An interrupted run is finished by running it
again.

### Rollout order

A daemon of the previous version cannot load converted records and can still
write v1 records. Each managed session also has a `broker heartbeat` sidecar
running the version that started the session. An older sidecar exits when
it reloads a converted record, cutting off the session's broker coordination.

1. Stop the agent-session daemons and running managed sessions on the machine.
   Wait for the per-session heartbeat sidecars to exit.
2. Install this version.
3. Run `agent-session lineage migrate --dry-run --format json` and review the
   result. Both modes exit 65 with `lineage-migrate-live-sessions` and list the
   affected IDs in `error.details.live_sessions` if any record to be converted
   has a fresh heartbeat for its current launch or a verified running runtime.
   Stop any listed sessions and let their last heartbeats expire before retrying.
   Then run `agent-session lineage migrate --format json` until it exits 0.
4. Start the daemons and restart the managed sessions with the new version.

## Closing a parent

A parent closes its own children before it reports done. `delete` and archive
enforce it:

- `agent-session delete <ID>`, `DELETE /sessions/{id}`, and
  `POST /sessions/{id}/archive` fail with `session-has-live-children` (data exit
  class; HTTP 409) while any session in this state directory, live or stopped,
  has the closing session as its parent. `details.children` lists
  them as `{machine, session_id, session_created_at}` and `details.scope` is
  `local`. Nothing is closed.
- `delete --orphan-children`, `?orphan_children=true`, or the archive body's
  `orphan_children: true` closes the session anyway. The result's
  `children` member, `{"scope": "local", "orphaned": [...]}`, records the
  children the caller acknowledged orphaning; it is present, with an empty
  `orphaned`, on every guarded delete or archive.
- A child matches on `(session_id, session_created_at)` of its parent. The
  machine label is not compared.
- The check is `local`: children on other machines (started with
  `start --via-console --machine`) are not seen. A global check through the
  board relay follows when board records carry lineage.
- There is no cascade: closing children is a multi-target destructive action
  and stays explicit.
- Serve maintenance recovery actions (`retry_delete`,
  `terminate_runtime_then_delete`, `remove_console_record`) finish a close that
  already started or remove a record whose runtime cannot be stopped; they
  retain their existing recovery boundary.

## `work`

```json
"work": {
  "program": {"provider": "github", "repository": "example-org/program-tracker", "number": 44},
  "issues": [{"provider": "github", "repository": "sympoies/nils-cli", "number": 2032}],
  "inherited": true,
  "revision": 1
}
```

| Field | Meaning |
| --- | --- |
| `program` | The work-mode program tracker issue, or `null`. At most one. |
| `issues` | The issues this session works on, sorted and distinct; at most 4. |
| `inherited` | `true` when the start named neither a program nor issues and both came from the parent. |
| `revision` | `1` when created; incremented by every `work set`. |

A session created with neither a program nor issues has no `work` member.
After a `work set` the member stays, even when both dimensions are empty, so its
revision keeps fencing later updates.

### References

Use `[github:]owner/repo#N` or `gitlab:group[/subgroup...]/project#N`.
JSON uses the same fields in `{"provider", "repository", "number"}`.

- `provider` is `github` (the default) or `gitlab`.
- GitHub requires exactly two repository components. GitLab allows two or
  more, up to 512 characters including separators. Each component contains
  1–100 ASCII letters, digits, dots, underscores or hyphens. Storage
  lowercases the full path.
- `number` is a positive decimal integer.

Only public references are accepted. Free text, whitespace, a missing number,
or more than 4 issues fail with `work-ref-invalid` (usage exit class; HTTP 400
on serve) before anything is created.

### Start flags and inheritance

- `--program <REF>`: at most one.
- `--issue <REF>`: repeatable, at most 4.
- `--no-inherit-work`: take nothing from the parent.

By default a child copies its parent's `program` and `issues`. An explicit
`--program` or `--issue` replaces that dimension only; the other is still
inherited. With `--no-parent` there is no parent to inherit from. The same flags
apply to `start --via-console`, where the caller's daemon resolves inheritance
from the caller's record and sends the resolved `work`.

`POST /sessions` accepts the resolved `{"program", "issues", "inherited"}`
object as `work` and stores it with `revision: 1`; unknown keys fail with
`work-ref-invalid`.

### Updating work

Work moves under its own revision, independently of the parent.

```bash
agent-session work set <ID> [--program R | --clear-program] [--issue R]... [--clear-issues] --if-revision N
```

- `--program` replaces the program and `--issue` (repeatable, at most 4)
  replaces the issues; a dimension that is not named is kept. `--clear-program`
  and `--clear-issues` empty one. At least one of the four is required
  (`work-ref-invalid`).
- `--if-revision` is required: the current revision, or 0 when the session has
  no `work`. Any other value fails with `work-revision-conflict` and
  `details.current_revision`.
- The result sets `inherited: false` and increments `revision`.
- **Authorization.** Inside a managed session the caller authenticates with
  its capability and may only set its own work (`work-set-forbidden`
  otherwise). An operator may set any session's.
- The result (`cli.agent-session.work-set.v1`) carries `session_id` and the
  new `work`.

`work` is separate from `work-context`. A work context is a short-lived
collision claim; `work` is the session's durable statement of what it belongs
to.

## `role`

`SessionRecord.role` is a configured bounded identifier or absent (null).
It records the explicitly assigned launch role. No account mapping is built in;
any number of sessions may share a role. The built-in operator rules require both coordinator roles to have a root
lineage.

- Written once at start; it never changes and is never inherited: a child of a
  coordinator has no role unless it is started with one.
- `agent-session start --role ROLE` sets it.
  By default a coordinator is a root: the role is accepted only on a start with no
  parent. Inside a managed session that means `--no-parent`; a successor
  coordinator is started with `--no-parent --role coordinator`, and an
  operator moves its predecessor's live children with
  `lineage set-parent <child> --parent <successor>`.
  Without `--no-parent` inside a managed session the start fails with
  `role-requires-root` before anything is created, on `start` and on
  `start --via-console`.
- A console start sends `role` as a top-level request key (`machine`,
  `no_parent`, `work`, `role`, `session`) and the daemon relays it as
  `session.role`, next to `session.lineage`; by default the daemon route refuses either coordinator role
  without `no_parent: true` with `role-requires-root`. A `role` the caller put in
  `session` itself is replaced. The aggregator forwards it in the target
  daemon's `POST /sessions` body.
- `POST /sessions` accepts an optional `role`, stored verbatim after
  validation. By default a coordinator requires a root lineage (none, or `parent: null`);
  a parented coordinator fails with `role-requires-root`. A malformed identifier
  or non-string value other than `null` fails with HTTP 400
  `role-invalid` before anything is created. The create response's `session` echoes it.
- Roles alone grant no session permissions. The narrow authenticated title-writer
  rule above uses recorded relationships without changing other session operations.
  An explicitly enabled forge policy may map the authenticated immutable launch
  context to a principal; see the shared forge identity policy specification.

## Forge launch context

An operator CLI start may supply `--forge-initiator ID`; it is refused inside a
managed session and with `--via-console`. Its bounded identifier and optional
role are stored in `lineage.forge_context` once. Managed starts with a bound
parent authenticate its broker capability and runtime incarnation before
inheriting the initiator. The child uses its own explicitly assigned role or
null. A `--no-parent` start or console root from a managed session preserves
the authenticated initiator only when the new root carries a role; a role-less
root started by a managed session has no launch binding. A bound root without a
role therefore always comes from a non-session launcher, which consumers may
treat as the human-launch shape. Parent changes and resume do not replace this
launch context.

A trusted non-session operator launcher may additionally pass `--attest-role`
with both `--forge-initiator ID` and `--role ROLE`. This records `attested_role`
in the immutable launch context for that session alone. The optional field must
exactly match `role`; absent provenance grants no attested role. It is omitted
on existing bindings and on ordinary launches. Direct local attestation
from a managed caller returns `role-attestation-forbidden`, including with
`--no-parent`. Console can sponsor an independently authorized
[attested root](console-attested-create-v1.md). Resume cannot request new
attestation. Parent changes, display metadata and resume preserve the original
provenance.

Every ordinary managed launch clears `attested_role`, including local and
Console children and `--no-parent` roots that retain an initiator. An ordinary
role label confers no attestation. Each replacement supervisor session
requires its own trusted local or Console attestation.

For example, the launcher requests `agent-session start --agent codex
--forge-initiator operator --role steward --attest-role` for each supervisor
replacement. The launcher must run in operator context; forwarding these flags
from a managed session or through generic HTTP does not attest the role.
Consumers must not infer this attestation for already-running sessions.

This is a same-OS-user trusted-launcher boundary, not isolation from arbitrary
code that can modify the private registry or impersonate the operator launcher.
A same-user process that removes its managed environment or replaces the broker
executable is outside this guarantee.

The authenticated attestation audit tuple includes `initiator`,
`session_created_at`, `attested_role`, `session_id` and `session_incarnation`.
A local attestation uses the configured operator-launcher identity. An
attested Console root uses the reserved daemon initiator `console-relay`.
The Console relay keeps its dispatch attribution in the private
[operation receipt](console-attested-create-v1.md#operation-and-replay).
Attestation is created with the new record. The original initiator,
creation time, role and session ID persist.

Generic HTTP `POST /sessions` refuses any `lineage.forge_context` with HTTP 400
`identity_session_binding_untrusted` before creating a record. HTTP authentication
does not verify the asserted initiator or role. Local operator launches and
authenticated local child launches produce the binding.

Authenticated Console child requests reconstruct context from the caller's
record, replacing caller-supplied lineage. Forwarding a bound context through
generic HTTP creation fails closed. The
[attested Console create contract](console-attested-create-v1.md) supplies a
daemon-owned forge context for fresh roots. It grants no authority for bound
child forwarding. Existing records without context cannot satisfy a required
forge binding.

`broker identity --session ID [--capability-file FILE] --format json` is a
metadata-only authenticated projection, with envelope
`cli.agent-session.broker-identity.v1` and data schema
`agent-session.forge-binding.v1`. It returns exact current session/incarnation,
creation time, the derived root and current parent references, initiator, role, and optional
`attested_role`. Consumers requiring a privileged role must check `attested_role`,
not the ordinary role, board labels, titles, or environment assertions. Capability,
registry readiness and heartbeat are required. A managed caller's session and
runtime must agree. The command does not renew registry state or modify session
records; it returns no forge credentials. This contract assumes a trusted
launcher under the same operating-system user, rather than credential isolation.

## Read surfaces

The session view (`agent-session list --format json`, `GET /sessions`, and the
start and create results) carries the stored `lineage`, `work`, and `role`
unchanged. Each is absent on records that have none; readers treat an absent
`role` as null.

## Failure codes

| Code | Exit class / HTTP | When |
| --- | --- | --- |
| `work-ref-invalid` | usage / 400 | A reference outside the grammar, more than 4 issues, or an invalid `work` object. |
| `lineage-invalid` | usage / 400 | A create body `lineage` with an invalid shape; a parent change that would make a cycle; a parent change on a session without lineage. |
| `identity_session_binding_untrusted` | usage / 400 | Generic HTTP creation supplied a forge launch context, or an attested Console create supplied caller-owned role, forge identity or attestation credentials. |
| `role-invalid` | usage / 400 | A malformed role identifier or non-string role. |
| `role-requires-root` | usage / 400 | A `role` on a start that has a parent, a parent named for a coordinator, or an attested Console create that supplies caller lineage or lacks explicit root intent. |
| `lineage-parent-mismatch` | usage / 400 | The console edge found `lineage.parent` differing from the relaying session. `console_start` forwards it, with `role-invalid`, `lineage-invalid`, `lineage-depth-exceeded` and `work-ref-invalid`, as a usage error. |
| `lineage-depth-exceeded` | usage | A start whose parent's derived depth is already 64, or a parent change that would put the child or a descendant deeper than 64. |
| `lineage-revision-conflict` | data | `lineage set-parent --if-revision` does not match. |
| `lineage-set-parent-forbidden` | data | A managed session changes the parent of a session whose current parent it is not. |
| `work-revision-conflict` | data | `work set --if-revision` does not match. |
| `work-set-forbidden` | data | A managed session sets another session's work. |
| `session-has-live-children` | data / 409 | A delete or archive of a session that local sessions name as their parent, without `--orphan-children`. |

## Origin and workspace

The additive `origin` and `workspace` members of `agent-session.session.v1`
record where a session was launched and provide a public grouping label:

```json
{
  "origin": {
    "parent": {"session_id": "coordinator-01", "machine": "worker-host"}
  },
  "workspace": "example-workspace"
}
```

`origin` is always an object in the CLI/serve session projection, with a
nullable `parent`. The parent contains only `session_id` and `machine`, never
paths, prompts, credentials, or runtime state. It is captured once. For CLI
starts, `AGENT_SESSION_ID` identifies the caller and `AGENT_SESSION_MACHINE`
identifies its machine; a local parent record or the normal machine identity
supplies the machine when that environment variable is absent. This is
untrusted descriptive provenance, independent of lineage authentication and
admission. Even an intentional `--no-parent` lineage root retains its actual
launch origin. A plain shell or HTTP create with no caller identity records
`{"origin":{"parent":null},"workspace":null}`.

`start --workspace SLUG` and the serve create `workspace` field select a
workspace explicitly. Without an explicit workspace, CLI starts copy the
known parent's workspace. Console starts compute origin and inheritance from
the authenticated caller's record before forwarding the self-contained
create body to the target host; the target need not have the parent record.
A raw CLI start with a remote parent identity records that origin, but cannot
inherit a workspace unless the parent record is available. No implicit remote
lookup occurs. A direct serve caller may supply `origin.parent` as descriptive
caller identity and must also supply any inherited workspace; the daemon's
own managed environment is never used as the HTTP caller.

A workspace uses the public-metadata slug value grammar: 1–64 bytes,
lowercase ASCII letters and digits, single `-` or `.` separators, alphanumeric
ends, no adjacent separators. Credential-shaped values and filesystem paths
are rejected. Invalid workspace values return `workspace-invalid` (usage/64,
HTTP 400) with a recovery command and hint. A malformed parent identifier
returns `origin-invalid` (usage/64, HTTP 400).

`agent-session workspace set ID SLUG [--format json]` assigns or replaces an
existing session's workspace under its record lock, without restarting it or
changing origin, lineage, work, or runtime. The JSON result contains `id`,
`origin`, and `workspace`. This affects inheritance by future children; it
never rewrites existing children. Workspace membership grants no authority.

Both fields survive resume, provider account handoff, and runtime replacement
because they belong to the session record, not its runtime. CLI start/list/
command and serve create/list projections expose the same fields. Older
records without these members project `origin.parent: null` and
`workspace: null`; older readers preserve the additive members through the
record's unknown-key passthrough. Schema versions remain unchanged.

The [operator rules file](../runbooks/operator-rules.md) owns the configurable
root requirement for both `coordinator` and `domain-coordinator`. Other lineage
limits retain their built-in behavior.
