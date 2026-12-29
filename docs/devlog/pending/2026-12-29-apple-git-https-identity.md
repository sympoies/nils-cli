## 2026-12-29 - Verify Apple Git configuration for HTTPS identity checks
<!-- devlog-id: 2026-12-29-apple-git-https-identity -->

### Result

- HTTPS credential and network checks accept an unknown scope only for the
  verified configuration of the active Xcode or Command Line Tools installation
  on macOS.

### Why / context

- Apple Git 2.54.0 labels its bundled helper unknown. Treating every such
  origin as trusted would also admit unrelated files.

### Evidence

- Two scope assertions failed before the change. The Linux fixtures exercise
  both installation layouts and refusal diagnostics. Git now returns key names
  without values.

### Links

- <https://github.com/sympoies/nils-cli/issues/5132>
