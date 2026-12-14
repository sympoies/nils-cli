# nils-agent-memory

An append-only conversation archive for agent sessions. For every managed
session it keeps what the user said and the agent's final answer for each turn,
and nothing else: no thinking, tool calls, tool results or intermediate output.

- Library crate `agent_memory`; `agent-session` is the single writer and calls
  it from its hook and notify paths.
- Contract: [conversation-archive-v1](docs/specs/conversation-archive-v1.md)
  (row schema, dedup key, layout, switches), with fixtures beside it.

## API

```rust
use agent_memory::{Archive, ArchiveConfig};

let archive = Archive::new(ArchiveConfig::from_env());
let outcome = archive.append(row); // never fails the caller
```

- `Archive::append` redacts `text`, then appends one row under a per-month lock.
  A failed write goes to a spool beside the archive; the next call drains it.
  `Outcome` says whether the row was written, a duplicate, spooled or disabled.
- `capture::{claude_hook, codex_hook, codex_notify}` turn provider payloads into
  rows. `key::dedup_id` derives the key a transcript reconciler must reproduce.
- `read::{read_file, select_records}` read `.jsonl` and `.jsonl.zst` files and
  choose one record per id.
- `close::close_months` compresses months that ended at least 7 days ago.

## Configuration

Switches resolve from `AGENT_SESSION_ARCHIVE_<NAME>`, then
`${XDG_CONFIG_HOME:-~/.config}/agent-session/archive.toml`, then the defaults:
`user` and `final` on; `mail_in`, `mail_out` and `notice` off. The directory is
`AGENT_SESSION_ARCHIVE_DIR`, the file's `dir`, or
`${XDG_DATA_HOME:-~/.local/share}/agent-session/conversations`.

The monthly close and late appends to a closed month need the `zstd` binary
(see `BINARY_DEPENDENCIES.md`).
