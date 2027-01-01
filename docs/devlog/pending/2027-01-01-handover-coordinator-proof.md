## 2027-01-01 - Check the current coordinator before domain handover
<!-- devlog-id: 2027-01-01-handover-coordinator-proof -->

### Result

- Added internal checks for the current session capability, live runtime, ready
  broker and operator designation. Managed handover remains disabled.

### Why / context

- A session can retain its role after another session takes over. Reading the
  protected file for each check makes replacement and removal effective without
  a restart.

### Evidence

- The ordinary capability check accepted a session without a designation and a
  resumed session with an old designation. The new tests also cover file trust,
  broker identity and disabled command and HTTP access.

### Links

- <https://github.com/sympoies/nils-cli/issues/5638>
