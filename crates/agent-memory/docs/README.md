# agent-memory Docs

`agent-memory` owns the conversation archive: the row schema, the redacting
append-only writer, the reader and the monthly close.

- [Conversation archive v1](specs/conversation-archive-v1.md): the frozen
  contract that the writer, the agy and send-origin capture, the transcript
  reconciler and downstream search tools build against.
- [Fixtures](specs/fixtures/conversation-archive-v1/): hook and notify payloads,
  synthetic transcripts, valid and invalid rows, and the expected dedup ids.
