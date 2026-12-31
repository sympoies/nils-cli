## 2026-12-30 - Isolate admission tests from ambient Claude settings
<!-- devlog-id: 2026-12-30-issue-5555-admission-provider-env -->

### Result

- Admission commands clear all four inherited Claude launch variables before
  applying fixture overrides.

### Why / context

- Fake tmux cannot consume the private launch environment.

### Evidence

- The live Claude policy test failed before and passed after with each variable
  set independently.

### Links

- <https://github.com/sympoies/nils-cli/issues/5555>
