## 2027-01-02 - Separated archive dispatch assertions from the prompt deadline
<!-- devlog-id: 2027-01-02-archive-dispatch-deadline -->

### Result

- The three archive tests run the CLI entry point in a library test process
  with a separate helper deadline. The production deadline stays at 250 ms.

### Why / context

- A missing capture file can mean the helper ran out of time. The tests need to
  verify the exact private payload and the separate activity outcome.

### Evidence

- Delaying the fake archive helper by 550 ms failed all three original tests
  and passed all three revised cases. Omitting delivery or adding an extra
  field failed all three revised cases.

### Links

- Refs #5590
