## 2026-12-24 - Read the guarded identity with one tmux client
<!-- devlog-id: 2026-12-24-4719-guard-identity-one-client -->

### Result

- A guarded identity check starts one tmux client in every stage. Only
  `cleanup` and the wrapped-paste proof did so before; the other stages started
  one client for each of the three variables.
- The check passes only when tmux exits 0 with exactly three rows and all three
  values are right. The first wrong or missing value names the refusal, so the
  codes stay as they were. There is no cache and no second read.
- A state directory with a line break in its path is now refused in every stage.
- On a slow host a send gets further before its budget ends. With 500 ms for each
  tmux call after the paste, a wrapped prompt is now confirmed. At 600 ms it is
  submitted but not confirmed; before, that happened at 500 ms.

### Why / context

- On one host, 61% of the tmux clients of `agent-session serve` read one of
  these variables. Session lists start the check in the background.
- A fallback to three single reads was considered and dropped. After one failed
  read it could pass a send that is refused today.
- `require_affordable_proof` keeps three single reads, because it takes a third
  of their time as the price of one tmux call.

### Evidence

- tmux 3.6 prints the rows before a missing variable and then exits 1. One
  answer therefore holds what the three reads showed.
- A counting tmux stub failed on the base, where a check started three clients.

### Links

- <https://github.com/sympoies/nils-cli/issues/4719>
