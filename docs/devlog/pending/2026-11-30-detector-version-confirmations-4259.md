## 2026-11-30 - Key test-change confirmations to a detector version
<!-- devlog-id: 2026-11-30-detector-version-confirmations-4259 -->

### Result

- Test-change confirmations stay valid across forge-cli releases that share the
  same test-change detector version; only a detector change (or an unknown
  release) yields test_changes_version_mismatch. Releases newer than the running
  binary, prerelease/build suffixes and non-canonical numbers are unknown. The
  detector bump is review-enforced; the rule and order are in
  `detector_version.rs`.

### Why / context

- Every patch release previously invalidated all published confirmations even
  when the recomputed digest was identical.

### Evidence

- Focused review-handoff tests; a same-digest confirmation from another release
  with the same detector version is accepted, a different detector version or
  changed digest is still rejected.

### Links

- <https://github.com/sympoies/nils-cli/issues/4259>
