## 2026-11-29 - Retire settled Claude sessions with --if-idle after completed turns
<!-- devlog-id: 2026-11-29-issue-4181-idle-delete-settled-stop -->

### Result

- agent-session delete --if-idle now retires a managed Claude session whose
  last turn completed, including turns that processed a mailbox wake. A Stop
  whose native idle proof was observed after it is settled, matching the status
  view, instead of staying pending until the next hook event.
- Idle-delete refusals name the failed predicate in the message and in
  details.state, including the new completion-evidence-pending state for a Stop
  without an idle observation.

### Why / context

- Every Claude turn leaves its Stop pending until a later accepted event
  rewrites the activity file; the delete guard read that raw state and refused
  as provider-event-pending forever, so resident sessions could not be retired.

### Evidence

- Integration fixtures drive real provider hooks for a turn, a tool-running
  wake and a following turn; they were red on the previous head and retire the
  session now. Unread mail with --if-unread-empty after a processed wake
  refuses with session-mailbox-not-empty.

### Links

- <https://github.com/sympoies/nils-cli/issues/4181>
