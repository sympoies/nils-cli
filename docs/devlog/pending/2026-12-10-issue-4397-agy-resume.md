## 2026-12-10 - Admit managed resume of a stopped agy session
<!-- devlog-id: 2026-12-10-issue-4397-agy-resume -->

### Result

- agent-session resume of a stopped interactive agy session relaunches the
  bridge, which sends one ACP session/load for the conversation the prior
  launch published, consumes its replay without opening a turn or writing the
  pane, then re-applies the model and the restricted mode before readiness.
- The bridge takes the cross-process conversation lock before it spawns the
  provider and holds it for its lifetime; a held lock is refused as
  agy-resume-writer-live, another record running the conversation as
  resume-source-live, a missing loadSession capability as
  agy-resume-unsupported and a replay or load result for another conversation
  as agy-resume-conversation-mismatch.
- The recorded agy process identity now carries its launch id, so readiness
  compares only processes this launch published while stop proof still checks
  every recorded process. start --agent agy --resume, restart, clear and
  automatic resume stay refused.

### Why / context

- agy admits a second writer to one conversation and does not persist its mode,
  so resume needed an agent-session writer lock and a post-load profile
  re-apply before it could be admitted (N8 of the agy provider design).

### Evidence

- Fake-stdio agy lib tests cover load-once without a turn, missing load
  capability, conversation mismatch, a held writer lock, another live record, a
  live recorded process, stop proof across launches and withheld restart and
  clear; the refusal tests failed before the change and pass after it.

### Links

- <https://github.com/sympoies/nils-cli/issues/4397>

### Follow-ups

- Agy sessions still running from before this change record an untagged process
  identity; stop or delete them before upgrading.
