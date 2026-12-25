## 2026-12-23 - Gate the first archive import of old Claude Code transcripts
<!-- devlog-id: 2026-12-23-issue-5126-archive-import-gate -->

### Result

- Import and reconcile store a Claude Code turn only when a row proves that it
  belongs to the session of the file. A turn that a fork can have copied is held
  back and counted. This also holds back the first turn of `claude -p` of 2.1.250
  to 2.1.333. No turn of a version before 2.1.250 is stored, because its
  transcripts show no difference.
- Prompts and answers with the same text in two roles are held back. The result
  counts them, and counts the skipped prompts of each version range by reason.
- Import and reconcile read the rollouts of archived Codex threads, and count
  compressed rollouts, which they do not read.
- Import and reconcile count the conversations of sessions without a role, which
  they do not store.

### Why / context

- A copied turn would be stored under the role of the fork. A missing old turn is
  acceptable, a turn under the wrong role is not.
- Earlier rules guessed where the copied turns end. Each new shape of a fork
  broke them, so ownership now needs a proof.
- Reconcile has no date limit, so it would store the turns from before the first
  date of an import. The import counts these rows as `missing_before_since`.

### Evidence

- Synthetic sessions of real Claude Code versions from 2.0.50 to 2.1.354 were
  forked with a local fake API, and the reader ran on these files.

### Links

- <https://github.com/sympoies/nils-cli/issues/5126>
