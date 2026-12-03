## 2026-12-03 - Reconcile unannounced Claude turns after a stop
<!-- devlog-id: 2026-12-03-issue-4444-turn-completion -->

### Result

- A later observed turn can complete a stopped stale turn and ignored
  completions are counted.

### Why / context

- A missing prompt hook otherwise leaves guarded notifications blocked;
  intervening work and known old turns must remain protected.

### Evidence

- The focused replay reproduced the working-to-waiting regression before the
  fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/4444>
