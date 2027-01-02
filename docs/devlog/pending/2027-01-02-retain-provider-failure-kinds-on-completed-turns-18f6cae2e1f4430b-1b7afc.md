## 2027-01-02 - Retain provider failure kinds on completed turns
<!-- devlog-id: 2027-01-02-retain-provider-failure-kinds-on-completed-turns-18f6cae2e1f4430b-1b7afc -->

### Result

- The session list and board preserve all ten bounded provider failure kinds,
  including service and unknown.

### Why / context

- Readers can identify a failed turn without inspecting terminal text. A 403
  in rendered text cannot override the hook's error type.

### Evidence

- The server error regression returned a null kind before the fix. A loopback
  probe of Claude Code 2.1.354 reported authentication_failed for HTML and JSON
  HTTP 403 responses without a separate status field.

### Links

- <https://github.com/sympoies/nils-cli/issues/3675>
