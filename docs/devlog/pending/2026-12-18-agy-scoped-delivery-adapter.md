## 2026-12-18 - Route restricted agy delivery through agent-session
<!-- devlog-id: 2026-12-18-agy-scoped-delivery-adapter -->

### Result

- Restricted authors request staged commit, branch push, and pull request
  operations through the bridge-owned delivery tool.

### Why / context

- The terminal sandbox restricts network access. The delivery runner verifies
  its checkout, principal and repository hooks before executing a typed
  operation.

### Evidence

- The scripted provider failed the expected missing-tool assertion on the
  baseline. The Tier A record binds the red run to issue #4894.

### Links

- <https://github.com/sympoies/nils-cli/issues/4894>

### Follow-ups

- The designated tester runs live agy delivery after release.
