## 2026-12-24 - Read the crew host list in its contract shape
<!-- devlog-id: 2026-12-24-issue-5135-crew-host-list-shape -->

### Result

- `remote-cli` reads the crew host list as `crew.ssh-hosts.v1` defines it:
  `sources.inventory_pin`, `name`, and `host_key` with `type` and
  `fingerprint`. The old field names are not read.
- A scanned key is trusted only when its type and its fingerprint equal the
  reference. `crew resolve` also prints `host_key_type`.

### Why / context

- The parser used field names from before the contract was fixed. Every crew
  call ended with `crew-invalid` before ssh started, also for unknown names.

### Evidence

- With the stubs in the contract shape, 28 of the 71 `remote-cli` tests failed
  before the change. No live crew service was contacted.

### Links

- <https://github.com/sympoies/nils-cli/issues/5135>
