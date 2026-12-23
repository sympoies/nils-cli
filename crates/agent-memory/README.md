# nils-agent-memory

The [conversation archive](docs/specs/conversation-archive-v1.md) stores managed
Claude and Codex prompts and final answers. The default directory is
`$XDG_DATA_HOME/agent-session/conversations`, falling back to
`$HOME/.local/share/agent-session/conversations`. The archive contains private
text even after secret redaction. Only sessions whose role is on the
[list of roles](docs/specs/conversation-archive-v1.md#roles) are stored, and the
list is empty by default. Set `AGENT_SESSION_ARCHIVE_USER=0` and
`AGENT_SESSION_ARCHIVE_FINAL=0` to disable both default sources. Mail in either
direction and notices are opt-in. See the [switches](docs/specs/conversation-archive-v1.md#switches)
for file settings and environment overrides.

A hook has 150 ms to save its rows. On a busy host it can miss that limit, and
the row is then not stored. In a test at a load of about 45, 5 of 264 tests of
the live hooks failed because a row was missing. This is a test result and not
the rate in normal use. `agent-session archive reconcile` restores a missed
prompt or answer from the transcript. The daemon runs it only when
`reconcile_minutes` is set. It does not restore a missed mail row, and
neither does `agent-session archive import`. Consider this before you turn on
`mail_in` or `mail_out`.

Use `capture` to map provider payloads to rows and `Archive::append` for
live writes. `transcript_import::import_roots` finds the Claude, Codex and agy
transcripts under the given provider directories and uses the same keys,
switches, redaction and locked appends. It waits for a month that live capture
holds, and it reports what it could not read or write. Live writes
spool redacted rows beside the archive before scanning the month. A successful
append or replay removes the matching receipt and retries pending rows.
`read::select_records` resolves duplicates across files.
`close::close_months` verifies compressed months before removing originals.
Closing and accessing compressed months require `zstd`.

`agent-session archive import`, `agent-session archive reconcile` and
`agent-session archive close-month` are the commands. See the [agent-session README](../agent-session/README.md#conversation-archive).

Run `cargo test -p nils-agent-memory` with `zstd` and `rg` on PATH.
