## 2026-12-14 - Match clear cards that have no final newline
<!-- devlog-id: 2026-12-14-clear-card-final-newline -->

### Result

- A clear or launch card file without a trailing newline is again recognised as
  a notice row; the Claude paste wrapper's added newline is forgiven once, only
  when the receipt text does not end in a newline.

### Why / context

- The receipt holds the card bytes, but the pasted Claude row's inner text
  carries one extra newline, so the digest never matched and the row stayed a
  plain user row.

### Evidence

- New clear_card_tests case failed on main (receipt bytes one fewer than the
  pasted inner text) and passes now; existing newline-terminated card and
  non-matching variants are covered.

### Links

- <https://github.com/sympoies/nils-cli/issues/4716>
