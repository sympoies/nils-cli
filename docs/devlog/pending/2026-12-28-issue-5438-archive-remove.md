## 2026-12-28 - Remove sessions or a speaker from the conversation archive
<!-- devlog-id: 2026-12-28-issue-5438-archive-remove -->

### Result

- `agent-session archive remove` removes the rows of sessions or of a speaker
  under one role from the months and the spool of a host. Without `--execute`
  it only counts.
- Marks beside the archive keep the rows out of live capture, import and
  reconcile. The result lists every copy as covered or not covered.

### Why / context

- Deleted rows came back, because import and reconcile compare only with the
  rows that a month has.
- Transcripts state no sender. So a speaker matches only live rows with a
  label, and the result counts the prompts without one instead of guessing.
- Import names the first session that ran a conversation. So a session mark
  also holds the conversations that the session ran.
- A message of a speaker is removed after its answer. The marks do not say whose
  row they hold, so only the message can lead a repeated removal to the answer.
  For the same reason no writer deletes the spool file of a removed row.

### Evidence

- The ten command tests cover open and compressed months, the spool, a held
  month lock, a stopped removal, unusable marks, the daemon and a second
  session of the same conversation. All fixtures are synthetic.
- Library tests cover a stopped speaker removal, a mark that cannot be written, a
  writer that checked before the mark, and JSON that is not a row. Each failed
  before its repair.

### Links

- <https://github.com/sympoies/nils-cli/issues/5438>
