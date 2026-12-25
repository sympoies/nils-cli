## 2026-12-23 - Archive the turns of a session before it changes
<!-- devlog-id: 2026-12-23-issue-4732-archive-before-transition -->

### Result

- A delete, archive, clear, account switch or `resume-move stop` first runs
  `archive reconcile` for that session. It waits at most five seconds and then
  continues in any case. It is off unless `reconcile_minutes` is above 0.
- The lifecycle journal has the outcome in an `archive-reconcile` row.
- A delete leaves a private note with the names of the conversations, so a later
  run still knows which role and session own the transcripts. A note is removed
  after 30 days, also while the periodic run is off.
- `archive reconcile --session` reads the conversations that the session ran,
  also one that it resumed from another session, and refuses an unknown id.
  Before, both cases succeeded with no rows, and a delete note could go away
  before its turns were stored.

### Why / context

- These changes remove the runtime, the conversation binding or the record that
  reconcile needs. A periodic run alone could come too late.
- The outcome is in the journal and not in the result of the change, because the
  result formats have other readers and the archive run is not part of them.

### Evidence

- Synthetic transcripts drive the real commands and the real daemon. The tests
  cover a failed run, a run over the time limit, an active run and a note that
  cannot be written.

### Links

- <https://github.com/sympoies/nils-cli/issues/4732>
