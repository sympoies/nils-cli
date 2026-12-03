## 2026-12-02 - Add a read-only agy companion
<!-- devlog-id: 2026-12-02-agy-read-only-cli-4364 -->

### Result

- Added read-only status, model and usage commands using the agy CLI.

### Why / context

- The upstream CLI owns authentication; unrecognized usage and model output
  remains available for future contract discovery.

### Evidence

- Synthetic provider fixtures cover the documented wrapper behavior.

### Links

- <https://github.com/sympoies/nils-cli/issues/4364>
