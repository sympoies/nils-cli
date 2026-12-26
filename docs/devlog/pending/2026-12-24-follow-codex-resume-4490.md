## 2026-12-24 - Follow a Codex /resume
<!-- devlog-id: 2026-12-24-follow-codex-resume-4490 -->

### Result

- A `/resume` in a managed Codex TUI now moves the session to the resumed thread,
  through the app-server proxy and in tmux mode.
- `/new`, `/clear` and `/resume` in the TUI record a `clear` continuity link.

### Why / context

- The proxy tracked only `thread/start`. After a `/resume`, a managed prompt was
  refused with `manual_marker_thread_mismatch`, and a typed prompt ended the turn
  projection.
- The TUI keeps one proxy connection across `/new` and `/resume`, so the response
  to `thread/resume` is enough evidence. `parentThreadId` and `ephemeral` tell a
  subagent or temporary thread apart.
- Codex refuses `thread/resume` for a thread that another process has open
  (`-32600`, "already has an active writer") and shows it read-only. The error
  response is therefore the evidence for the conflict.
- In tmux mode only a hook sees the thread. The event carries a digest, so the
  hook sends the exact identity after the refusal and then repeats the event.
- A prompt in a `/side` chat runs the same hook, but Codex cannot reopen that
  thread. `agent-hook` reads the session metadata of the transcript and sends the
  identity only for a primary thread. A check for a missing transcript is not
  enough, because a saved side chat has one (`attached_thread`).
- In app-server mode the TUI opens a `/side` chat with `thread/fork`, not with
  `thread/resume`. The proxy tracks both, and the response shows a side chat
  (`ephemeral` or `attachedToThreadId`).

### Evidence

- The proxy tests and the integration test with a real tmux server and the real
  `agent-hook` failed before the change.
- Live checks with Codex 0.177.3 covered `/new`, `/resume`, the conflict,
  `restart` in both modes and an account switch. They found that the refused
  `thread/resume` was not shown.

### Links

- <https://github.com/sympoies/nils-cli/issues/4490>
