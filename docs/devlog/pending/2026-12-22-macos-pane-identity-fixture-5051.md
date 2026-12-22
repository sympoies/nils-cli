## 2026-12-22 - Keep modeled pane identity within the admission budget
<!-- devlog-id: 2026-12-22-macos-pane-identity-fixture-5051 -->

### Result

- Serve the fixed pane identity through the guarded-send fixture shell fast
  path. Expose the resolved Python interpreter in the structured-composer
  fixture's private PATH for modeled captures and other commands.

### Why / context

- Starting the model through the macOS Python launcher could consume the
  production one-second budget for identity probes and composer captures.

### Evidence

- An injected delay in the model reproduced an Enter count of zero before the
  fixture change. The existing assertion passed afterward with the same delay.

### Links

- <https://github.com/sympoies/nils-cli/issues/5051>
