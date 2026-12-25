## 2026-12-23 - Reconcile the conversation archive with the provider transcripts
<!-- devlog-id: 2026-12-23-issue-4732-archive-reconcile -->

### Result

- `agent-session archive reconcile` stores the whole spool and then the turns
  that only the provider transcripts have. The daemon runs it at start and
  every `reconcile_minutes`. The default is `0`, which means no periodic run.
- The last turn of a session that has ended is stored with `incomplete: true`
  when it never completed. The last turn of a live session waits.
- Only sessions whose role is on the `roles` list of `archive.toml` are archived,
  by live capture, import and reconcile alike. The list is empty by default.

### Why / context

- Live capture has a deadline, so a busy host can lose a row. Reconcile adds
  that row later from the transcript, once, under the same id.
- The first run stores every old turn of the listed roles, so the periodic run
  needs a decision by the operator after the import of the host.
- The daemon starts reconcile as a child process, so a slow or failed run
  cannot stop the daemon.

### Evidence

- Synthetic transcripts drive the real command and the real daemon. The tests
  cover a row lost at the hook deadline, a killed run, a second run at the same
  time and a live session.

### Links

- <https://github.com/sympoies/nils-cli/issues/4732>
