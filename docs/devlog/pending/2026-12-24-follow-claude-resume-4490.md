## 2026-12-24 - Follow a Claude /resume and show switches that were not followed
<!-- devlog-id: 2026-12-24-follow-claude-resume-4490 -->

### Result

- A `/resume` typed in a managed Claude session now moves the session to the
  resumed conversation and records a `clear` continuity link.
- A switch that cannot be followed appears in the session view as
  `conversation_switch`. `restart` and an account switch refuse with
  `conversation-switch-unfollowed` until it is settled.
- The automatic Claude failover and same-account recovery refuse in the same
  case, before they stop the provider. The incident keeps the reason.
- A switch back to an earlier conversation drops the links that lead there, so
  the chain never enters a conversation twice.

### Why / context

- Only `/clear` moved the binding before. After a `/resume`, a restart or an
  account switch reopened the old conversation and reported success.
- A `claude --resume` inside a tool call sends the same hook with the same
  managed identity. The terminal session of the Claude process (`CLAUDE_PID`)
  tells the two apart.
- The link kind stays `clear`, meaning "same runtime, another conversation",
  because relay readers accept only `clear`, `restart` and `resume`, and the
  last two must keep the conversation.

### Evidence

- Each new test failed before its fix: the chain, the rebind, the conflict, the
  refusals, and the Codex prompt in another thread.
- Live checks with disposable sessions found two more cases. A restart stopped
  the provider before it noticed that it could not open the conversation again.
  Codex runs its hooks in their own terminal session, so its switch was not
  shown. Both have a test that failed first.

- The review found that a switch was lost when `agent-hook` stopped the helper
  after two seconds, while the helper waited for the record lock. The switch is
  now written before the session scan and the lock.

### Links

- <https://github.com/sympoies/nils-cli/issues/4490>

### Follow-ups

- Codex still has to rebind on `thread/resume` and on a prompt hook that names
  another thread.
- Boot recovery opens the bound conversation without saying that the provider
  showed another one (#5166).
