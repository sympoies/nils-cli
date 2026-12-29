## 2026-12-29 - Recognize the Codex prompt after a plain tmux restart
<!-- devlog-id: 2026-12-29-issue-5163-codex-tmux-restart -->

### Result

- Restart checks the replacement's empty composer and status footer after
  the Codex resume indicator clears in plain tmux. Turn state stays unchanged.

### Why / context

- A resumed Codex can display its prompt before it emits any turn hook.
  Requiring a hook at that point made a successful restart report
  restart-not-ready.

### Evidence

- Reproduced with Codex 0.180.0 in tmux. The original conversation was visible
  when restart exited 1 with send-idle-unobservable. Regression cases cover the
  prompt, a partial redraw followed by a complete prompt, loading with and
  without a composer, a draft and provider exit.

### Links

- <https://github.com/sympoies/nils-cli/issues/5163>
