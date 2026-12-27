## 2026-12-27 - Mask credentials embedded in agy usage output
<!-- devlog-id: 2026-12-27-agy-usage-credential-redaction -->

### Result

- Usage masks embedded bearer credentials, credential parameters, URL userinfo
  and credential collections while keeping numeric token counts visible.

### Why / context

- The provider can repeat a raw string in a normalized window and its summary.
  Masking the assembled result covers each copy.

### Evidence

- Two synthetic CLI acceptance tables failed on the original output and passed
  after the fix. The named-field regression table also passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4422>
