# History change stream v1

The producer contract for [#2514](https://github.com/sympoies/nils-cli/issues/2514)
extends [Serve history and archive v1](serve-history-v1.md). Runtime availability
begins when the implementing change ships.

## Subscribe

Open `GET /history/sessions/{history_id}/events/v1` with the same server
`Authorization: Bearer …` as the messages GET. The selector is the opaque
`id` from the history catalog on that daemon. It binds the provider, launch
profile and provider session. Each stream covers exactly one history identity.
The server checks the bearer before looking up the identity. It resolves the
transcript internally through the configured catalog.

Successful responses use `Content-Type: text/event-stream` and
`Cache-Control: private, no-store`. Before opening a stream the server uses
the standard serve JSON error envelope.

| Status | Error code | Meaning |
| --- | --- | --- |
| 401 | `unauthorized` | Missing or invalid bearer |
| 404 | `history-session-not-found` | History identity did not resolve |
| 422 | `history-change-unsupported` | The resolved history provider has no stream support |
| 429 | `history-change-capacity` | The stream limit is reached; retry with backoff |
| 500 | `history-read-failed` | The transcript could not be read |
| 503 | `token-not-configured` | The daemon has no bearer configured |

Claude and Codex support the stream. For a known history identity whose
provider returns 422, use the existing messages GET with polling.

## Events

```text
event: history-change
id: <opaque event cursor>
data: {"schema_version":"agent-session.history-change.v1","history_id":"<history_id>","kind":"sync"}

```

The first event on every connection has `kind: "sync"`. Subsequent events use
`kind: "changed"` when the producer observes transcript changes, including
mid-turn appends, replacement, compaction or truncation. An ordinary append
that contains only an incomplete trailing line does not advance the stream
until a newline completes a record. Changes can coalesce, and some changes
affect only provider bookkeeping. The payload contains only the fields shown.
Transcript paths, raw provider rows and message bodies stay out of the stream.

The daemon samples at most once every 250 ms per stream and admits at most
64 concurrent streams. Each stream keeps bounded observation state with no
event backlog. During idle periods the server sends an SSE comment heartbeat
every 15 seconds. Comments carry no cursor. Closing the connection releases
its stream slot and stops its observation work.

## Reconcile

The SSE event `id` is opaque and scoped to the connection and history
identity. Clients may send it back in `Last-Event-ID`. The producer always
starts the new stream with a fresh `sync`, regardless of whether the client
supplied an event ID. There is no event replay. The event cursor is separate
from all message paging cursors.

After either event kind, read
`GET /history/sessions/{history_id}/messages?direction=latest` with the
consumer's usual page limit and parts setting. Replace the retained latest
page with that response, keyed by normalized message `id`, so reconnects or
repeated reads cannot duplicate rows and truncation can remove stale rows.
Use the returned `older_cursor` when rebuilding any additional retained
pages. The recovery window is the history currently available through those
GETs, subject to their existing limits. A change already discarded by the
provider before reconciliation cannot be recovered by the stream.

Keep refreshes for one identity serialized. If an event arrives during a
refresh, refresh again after the current read finishes. On a failed read, leave
the identity pending for retry. Reconnect on EOF or after a heartbeat timeout,
then reconcile on the new `sync`. The messages GET remains the source of
normalized content and ordering.
