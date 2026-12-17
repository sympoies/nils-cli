## 2026-12-18 - Recover unread mail when filesystem events go missing
<!-- devlog-id: 2026-12-18-issue-4880-mailbox-recheck -->

### Result

- Any-unread waits recheck the registry after at most 500 ms of notification
  silence, within the original deadline.

### Why / context

- An atomic registry replacement can go unreported on macOS. A deadline read
  alone could leave an early arrival waiting for the entire timeout.

### Evidence

- A connected but silent watcher failed the five-second arrival assertion
  before the fix. All 27 mailbox wait and contention tests passed after it with
  eight test threads and a symlinked temporary root.

### Links

- <https://github.com/sympoies/nils-cli/issues/4880>
