## 2027-01-01 - agy-cli identifies named access-only pulls locally
<!-- devlog-id: 2027-01-01-agy-named-pull-nickname -->

### Result

- The prompt, current account and live diagnostics row show the matching named
  pull without saving a profile.

### Why / context

- Access tokens rotate independently. Named pulls retain the account email, so
  the existing layout and identity checks can identify a login locally. Only
  saved profiles protect a login during a switch.

### Evidence

- Seven synthetic CLI tests passed, covering rotated credentials, cached
  output, duplicate matches, saved profiles and rejected paths.

### Links

- <https://github.com/sympoies/nils-cli/issues/5305>
