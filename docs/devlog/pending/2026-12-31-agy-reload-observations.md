## 2026-12-31 - Keep observed agy workers through a failed reload
<!-- devlog-id: 2026-12-31-agy-reload-observations -->

### Result

- The locked replacement check now includes the pre-close tree and all earlier
  worker observations. An incomplete capture blocks replacement.

### Why / context

- A child can leave the pane during close. A later runtime listing cannot
  recover an identity discarded by a failed exchange or an unstable capture.

### Evidence

- With the detached child alive, the fixture recorded two initializations
  and two prompts before repair and one of each afterwards. All 19
  provider-exit tests passed with retries disabled.

### Links

- <https://github.com/sympoies/nils-cli/pull/5600>
