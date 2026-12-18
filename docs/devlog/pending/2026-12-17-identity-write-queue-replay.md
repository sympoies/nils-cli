## 2026-12-17 - Queued writes replay once as their principal
<!-- devlog-id: 2026-12-17-identity-write-queue-replay -->

### Result

- `forge-cli identity queue list|show|run` observes and replays queued writes.
  `run` sends each due job once, after its `not_before`, re-authorized from
  scratch as the principal it was queued under; the replaying process's own
  asserted principal does not apply.
- A job is claimed by linking it from `pending/` into `running/`, so concurrent
  runs send it at most once. A job left in `running/` by a crash is reported as
  `unknown` and is never replayed automatically.
- Outcomes are `succeeded`, `failed` and `rate_limited_again` (back to pending
  with an attempt counted, failed on the third). A refusal before anything is
  sent that clears by itself, such as a session bound to another principal, skips
  the job; any other refusal fails it, so it is never sent twice. A job whose
  id or payload copies no longer match is failed and not sent. Replays are audited as `write_replayed` and
  `write_replay_skipped`.

### Why / context

- Last of four steps for #4826: a rate-limited write is queued and then sent
  once, as the same principal, after the provider's reset time.

### Evidence

- Integration tests cover a job that is not due, a due replay with the original
  arguments, a second and two concurrent runs sending once, a replay limited
  again, a crashed job staying unknown, and a session-bound skip. Completions,
  the operation-effect classification and both specs are updated.
