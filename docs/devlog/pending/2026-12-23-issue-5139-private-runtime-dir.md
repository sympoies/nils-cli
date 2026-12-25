## 2026-12-23 - Create the private runtime directory in one step
<!-- devlog-id: 2026-12-23-issue-5139-private-runtime-dir -->

### Result

- Two first uses of the Codex app-server runtime directory at the same time both
  succeed. Before, one of them could fail with
  `codex-app-server-runtime-dir-unsafe`.

### Why / context

- The directory was created with the default mode and got `0700` in a second
  step. Another process that checked it between the steps refused it.

### Evidence

- A test starts four first uses at once in an empty runtime directory. It failed
  before the change with the code that CI had reported.

### Links

- <https://github.com/sympoies/nils-cli/issues/5139>
