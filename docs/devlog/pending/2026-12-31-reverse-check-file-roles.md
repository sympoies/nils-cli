## 2026-12-31 - Check both file modes before exempting high-tier reviews
<!-- devlog-id: 2026-12-31-reverse-check-file-roles -->

### Result

- Reverse checks treat ambiguous text inputs, reserved instructions and
  documents in hidden or script directories as production.
- Each path uses both existing modes. Regular tests can be executable. Symlinks
  and gitlinks cannot qualify as tests.

### Why / context

- A document pattern hid build inputs. Reading only the head mode also hid a
  script replaced by prose.

### Evidence

- Before the repair, synthetic direct and queued merges admitted all three text
  inputs and the former executable without reverse evidence.

### Links

- <https://github.com/sympoies/nils-cli/issues/5250#issuecomment-8241400938>
- <https://github.com/sympoies/nils-cli/pull/5606>
