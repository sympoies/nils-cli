# Session context usage v1

`list`, session inspection (`command ID --format json` and the HTTP session
endpoint), and board records may include the additive `context_usage` object.
Existing envelope versions remain unchanged; consumers must accept a missing
object and nullable members. The board advertises `context_usage.v1`.
Usage is a read-time projection. Only derived launch configuration facts are
persisted with the runtime identity; reading usage never updates the record.
The board closed-record ledger may retain these allowlisted facts in its
historical snapshot.

```json
{
  "context_usage": {
    "used_tokens": 130,
    "window_tokens": 200000,
    "source": "claude-transcript",
    "observed_at": "2026-01-01T00:00:00Z",
    "model": "claude-haiku-4-5-20251001"
  }
}
```

| Member | Type | Meaning |
| --- | --- | --- |
| `used_tokens` | unsigned integer or null | Latest provider context usage, after any compaction. |
| `window_tokens` | positive unsigned integer or null | Capacity supported by provider facts or an unambiguous known model. |
| `source` | string or null | `claude-transcript`, `codex-rollout` or `agy-usage-update`. |
| `observed_at` | RFC3339 string or null | Provider event time, or for `agy-usage-update` the bridge frame receipt time; never replaced with the time of a poll. |
| `model` | string or null | Model reported by the matching provider observation. |

## Read one session

Use `agent-session context-usage ID` in synchronous hooks. It prints the
current token count (including zero) or `unavailable` if the observation or
count is missing. With `--format json`, the `cli.agent-session.context-usage.v1`
envelope contains only the resolved managed `id` and optional `context_usage`
in `data`. An exact ID takes precedence over a unique prefix.

The command reads the managed record directly. It does not query tmux,
refresh the session, or write state. With no recorded provider identity it
succeeds and omits `context_usage`, even for a stopped Codex session with
matching history. If `command` later recovers and saves that identity,
subsequent reads use it. A change to the session, runtime, conversation or
provider configuration during projection fails with `session-runtime-changed`.
A conflicting live conversation observation also fails the read.

## Provider observations

Claude usage sums the latest matching non-sidechain assistant message's
`input_tokens`, `cache_read_input_tokens`, and `cache_creation_input_tokens`.
Output tokens are excluded. Codex uses `last_token_usage.total_tokens`, including
that turn's input (cached input included) and output, rather than the cumulative
`total_token_usage`. Its capacity comes from `model_context_window`; its model
comes from the preceding `turn_context` in the same bounded read.

agy has no provider transcript for a live conversation. Its bridge captures the
`usage_update` session updates the ACP provider pushes around `session/new` (and
any later update for the same conversation) and persists the latest bounded
`used`/`size` facts as a private per-session snapshot bound to the conversation
id. `used_tokens` and `window_tokens` are exactly those frame facts;
`observed_at` is the bridge frame receipt time because the frames carry no
provider timestamp; `model` is null because the frame reports none.

The snapshot is written only by the bridge on provider frames, never by a usage
read; re-projection re-binds it to the session's provider resume identity, and
a later frame (including one after a compaction) replaces it. A missing,
corrupt, foreign-bound or unbounded snapshot projects nothing and the object
stays absent. The snapshot is a small private file read directly per
projection; no discovery or transcript cache is involved.

Claude capacity first uses a valid `CLAUDE_CODE_MAX_CONTEXT_TOKENS` from the
launch environment or inline `--settings` JSON `env` object (the latter wins).
It must be a positive decimal integer within JavaScript's safe-integer range.
Only the parsed capacity is retained, bound to that runtime and a digest of
launch arguments, executable, profile name and configured provider root; resume
refreshes it. A changed launch configuration rejects the old snapshot and
re-evaluates explicit arguments. Configuration files and wrapper-internal
settings are not read or cached, so changing them cannot reuse a cached fact
from those files.

Older records can recover an explicit inline override from their stored
launch arguments, never from the environment of a later reader. Settings-file
and implicit provider configuration are not inferred by this projection.
New Claude panes pin the relevant current launch environment, including
clearing absent values from a long-lived tmux server; inline settings still win.

Without a valid override, capacity uses one conservative table, including
explicit `[1m]` variants. Unknown models and models whose base ID does not
distinguish the active 200K/1M variant return null. A capacity inferred from a
model describes that known variant; it cannot infer account or gateway
overrides. See the
provider's [model configuration](https://code.claude.com/docs/en/model-config).

The source is bound to the managed session's provider resume identity and
configured provider root, using bounded unique-match discovery. One CLI `list`
request shares a complete Codex history-header scan across records with the same
provider root, effective configuration and launch profile. It keeps arbitrary
filenames, requires a unique matching header, and revalidates each selected source
before reading usage. A truncated scan supplies no sources, including ids already
seen. The snapshot is discarded after the query; later queries rediscover sources.

Other projections, including Claude usage, single-record inspection, serve and
board collection, keep their 30-second per-binding discovery cache. Each usage
read considers at most the final 256 KiB, skips partial lines, and caches only
the five allowlisted facts with a file fingerprint. Within the discovery cache
lifetime, unchanged files require no transcript-body read. Both existing source
and observation caches are bounded to 256 entries. No path reads a complete
large transcript for usage; batched discovery reads only bounded leading metadata.

Missing, replaced, truncated, or unreadable files do not reuse cached usage.
A compaction boundary invalidates earlier usage until a later valid observation
appears. If no observation is present in the bounded tail, the object is absent.
A valid but old observation retains its original `observed_at`; consumers choose
their own freshness threshold. No percentage or remaining-token estimate is
added. Board projection drops unknown members and never includes transcript
paths, conversation text, or provider cache internals.
