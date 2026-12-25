## 2026-12-23 - Gate the first archive import of old Claude Code transcripts
<!-- devlog-id: 2026-12-23-issue-5126-archive-import-gate -->

### Result

- Import and reconcile store no turn that a fork could have copied without a mark
  from a session of an older Claude Code version. This includes a fork by a newer
  version, and one that starts with an image, a local command or a scheduled
  prompt. No turn of a version before 2.1.250 is stored, because its transcripts
  show no difference.
- Prompts and answers with the same text in two roles are held back. The result
  counts them, and counts the skipped prompts of each version range by reason.
- Import and reconcile read the rollouts of archived Codex threads, and count
  compressed rollouts, which they do not read.
- Import and reconcile count the conversations of sessions without a role, which
  they do not store.

### Why / context

- A copied turn would be stored under the role of the fork. A missing old turn is
  acceptable, a turn under the wrong role is not.
- Reconcile has no date limit, so it would store the turns from before the first
  date of an import. The import counts these rows as `missing_before_since`.

### Evidence

- Synthetic sessions of real Claude Code versions from 2.0.50 to 2.1.354 were
  forked with a local fake API, and the reader ran on these files.

### Links

- <https://github.com/sympoies/nils-cli/issues/5126>
