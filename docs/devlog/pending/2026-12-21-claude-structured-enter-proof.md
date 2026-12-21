## 2026-12-21 - Guard structured Claude Enter against visible composer conflicts
<!-- devlog-id: 2026-12-21-claude-structured-enter-proof -->

### Result

- Structured Claude sends withhold Enter on visible composer conflicts. After
  empty admission, an unobservable paste can receive one Enter. Delivery
  requires provider acknowledgement.

### Why / context

- The physical pane can reveal an owner edit when the joined capture fails.
  A cleared composer alone leaves the delivery receipt unknown.

### Evidence

- Fake-tmux integration regressions reproduced both failures before the repair
  and passed afterward.

### Links

- <https://github.com/sympoies/nils-cli/pull/5025>
