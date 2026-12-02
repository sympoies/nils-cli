## 2026-12-02 - Support committed test-change declarations
<!-- devlog-id: 2026-12-02-support-committed-test-change-declarations-18ed782ed64959c0-11876 -->

### Result

- Review admission can combine body rows with a declaration file committed at
  the reviewed head.

### Why / context

- Large test-change declarations can exceed provider body limits while still
  requiring exact rows and independent confirmation.

### Evidence

- Fake-provider tests cover file and body declarations, confirmation changes,
  invalid files, and 500 deleted tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4234>
