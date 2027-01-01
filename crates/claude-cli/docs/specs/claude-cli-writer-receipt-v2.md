# Claude credential writer receipts v2

## Requesting a receipt

For `auth publish`, set `writer_receipt_schema` to
`"nils.claude-writer-receipt.v2"` beside `publication_attempt_id` in the
admitted snapshot. For `auth remote pull --all`, put the field on each
profile that needs Keychain evidence.

Omitting the field selects [v1](claude-cli-writer-receipt-v1.md) for a
receipt-bearing write. Its exact two-store shape and projection behavior
stay unchanged. An unknown selector or a request without a valid generation
and attempt fails before any account write. Remote profiles without an
attempt or selector continue to produce no receipt.

V2 uses the v1 admission rules, accounts lock, file location, permissions,
generation and attempt fields, and invalidation protocol. It changes
`schema_version` to `nils.claude-writer-receipt.v2` and adds exactly one
entry to `stores`. A fully verified publication has these stores.

```json
{
  "account_credentials": {"state": "verified"},
  "account_config": {"state": "verified"},
  "keychain": {"state": "verified"}
}
```

Successful writes return the persisted object in `result.writer_receipt` or
`result.profiles[].writer_receipt`. On failure the incomplete observation
may exist only on disk. If any profile requests v2, the remote result omits
`into` and all `config_dir` fields and hides directory paths in text output.
The receipt contains no service name, path, item contents, token, prefix,
digest or process output.

## Keychain states

| State | Writer observation |
| --- | --- |
| `pending` | No durable outcome yet, including interruption before the readback was recorded. |
| `not_required` | The platform has no default Keychain and no override enabled it. |
| `skipped` | The caller chose `--keychain off` or explicitly disabled the Keychain with `CLAUDE_AUTH_KEYCHAIN=off`. |
| `unavailable` | The writer could not access the Keychain service for projection. |
| `failed` | An invalid item, rejected or oversized write, or unsuccessful readback prevented verification. |
| `verified` | After writing, the writer read the same account and service for the exact account config directory and found the complete expected access-only `claudeAiOauth` object. |

The writer fences previous evidence with all three stores pending before
changing the marker or either file. It verifies both files, updates only
`claudeAiOauth` in the directory-specific item, then reads that item back.
The write uses the existing bounded `security -i` stdin command. The writer
records the Keychain outcome, rechecks both files before completion, and
persists completion last.

Required mode fails unless the Keychain is verified. Auto mode can complete
with a skipped, unnecessary, unavailable or failed projection. Once the
write reports success, a missing, unreadable or mismatched item fails with
`keychain-readback-failed` in both auto and required modes and leaves the
attempt incomplete. A process interruption before verification also leaves
the attempt incomplete.

## Consumer checks

Require a fresh successful publication for the intended directory. Match
the exact v2 schema, entire admitted generation (including account and
snapshot), and attempt. Require `completed` and both file states verified.
Check the Keychain state against local policy. A consumer requiring the
Keychain must require `verified` even when the outer command succeeded.
Reject missing, unknown, malformed or pending evidence. The separate
`keychain` result string is insufficient for this decision.

A receipt is a historical observation. It cannot establish current store
contents, provider validity or runtime adoption. After interruption or
restart, republish the admitted snapshot under the lock and repeat the
[v1 recovery and freshness checks](claude-cli-writer-receipt-v1.md#ordering-durability-and-recovery).
