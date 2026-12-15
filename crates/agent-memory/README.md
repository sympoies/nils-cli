# nils-agent-memory

The `agent_memory::transcript_import` library reads Claude and Codex transcripts
and imports user prompts and final answers into the [conversation archive](docs/specs/conversation-archive-v1.md).
The caller supplies a redactor. Repeated imports skip rows already in the archive.

Run the importer tests with `cargo test -p nils-agent-memory`.
