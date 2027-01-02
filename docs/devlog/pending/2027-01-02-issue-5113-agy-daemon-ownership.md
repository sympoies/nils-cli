## 2027-01-02 - Keep agy daemon commands refused
<!-- devlog-id: 2027-01-02-issue-5113-agy-daemon-ownership -->

### Result

- Recorded the agy 1.6.7 event order and cleanup limits in the provider design.
  The approval policy stays unchanged.

### Why / context

- The daemon call remained open across two prompt responses. A detached process
  can outlive the boundary that stop verifies.

### Evidence

- A disposable Linux ACP session, managed fake-provider sessions with real
  children, a marked survivor control and 70 focused tests. The macOS
  assessment used source review only.

### Links

- <https://github.com/sympoies/nils-cli/issues/5113>
