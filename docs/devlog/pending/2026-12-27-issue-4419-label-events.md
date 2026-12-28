## 2026-12-27 - Read GitHub issue and pull request label history
<!-- devlog-id: 2026-12-27-issue-4419-label-events -->

### Result

- The forge-cli issue label-events command lists label additions and removals
  in time order and can filter by exact name.

### Why / context

- A label snapshot cannot tell callers when a label was applied or removed.
  Reusing the issue timeline reader keeps every page under the configured read
  budget and prevents callers from acting on partial history.

### Evidence

- Fake-provider tests covered two pages, ordering, filtering, the background
  identity audit and typed failures. Bash and Zsh completion checks passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4419>
