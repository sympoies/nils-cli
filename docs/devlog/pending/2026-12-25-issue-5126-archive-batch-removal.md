## 2026-12-25 - Remove the rows of one archive import or reconcile run
<!-- devlog-id: 2026-12-25-issue-5126-archive-batch-removal -->

### Result

- Each import and reconcile run that writes marks its rows with a batch id. A
  run that was stopped leaves its id to the next run of the same command.
- `agent-session archive remove-batch` counts the rows of one batch and removes
  them with `--execute`, from open and closed months. It never removes a row of
  another batch or one without a batch.

### Why / context

- An import can store wrong rows, and the archive had no way back. The central
  copy, a later reconcile run and a transcript that is gone limit what a
  removal can do. The spec states these three effects.

### Evidence

- Synthetic transcripts drive the real commands: an import and its removal
  once, open and closed months, a failed month that a repeat finishes, and a
  run that was killed.

### Links

- <https://github.com/sympoies/nils-cli/issues/5126>
