## 2026-12-27 - Move Linux portal capture to zbus 6.9
<!-- devlog-id: 2026-12-27-screen-record-zbus-5396 -->

### Result

- The synchronous screen-record API drives async D-Bus calls and response
  streams with zbus::block_on.

### Why / context

- RUSTSEC-2026-0724 affects all zbus 5 releases. The patched client requires a
  newer windows-sys and windows-link pair than its runtime, so the bans policy
  records those exact duplicates.

### Evidence

- The advisory audit failed on zbus 5.19.0 and passed on 6.9.0 with no advisory
  ignores. All 144 Linux package tests passed. Live Wayland capture was not
  exercised.

### Links

- <https://github.com/sympoies/nils-cli/issues/5396>
