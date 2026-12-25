## 2026-12-25 - Approve agy write_file requests that append
<!-- devlog-id: 2026-12-25-agy-write-file-append-5181 -->

### Result

- The agy bridge approves a write_file permission request whose rawInput
  carries a boolean Append beside Path and Content, so appending to a file
  inside the workspace no longer ends the agy turn. The exact field count still
  refuses unknown keys and a non-boolean Append, and the design document's
  write rule names the field.

### Why / context

- The bridge refused the append request as unexpected-input because Append was
  not an accepted write_file field, and agy ends its turn after a refusal. The
  same write without Append was approved because the path was inside the
  workspace.

### Evidence

- Request shape from a disposable agy 1.6.4 session with synthetic files. The
  new test failed with unexpected-input before the fix and the write-approval
  module passes after; the package-scoped local-fast lane passed with 4415
  tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/5181>
