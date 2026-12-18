## 2026-12-18 - Verify the Apple Git configuration in restricted agy delivery
<!-- devlog-id: 2026-12-18-agy-apple-git-context -->

### Result

- The delivery runner accepts the standard root-owned, admin-writable
  applications directory above the bundled Git configuration. Adapter tests
  bind checkout leases to their fixture.

### Why / context

- Apple Git reads system configuration inside Xcode. The directory mode check
  rejected that origin even with a canonical checkout path.

### Evidence

- Both launch failures reproduced on macOS. Correcting the ancestor check made
  both tests pass and exposed one lifecycle lock in the sentinel state
  directory. Isolating lease state reduced that count to zero.

### Links

- <https://github.com/sympoies/nils-cli/issues/4901>
