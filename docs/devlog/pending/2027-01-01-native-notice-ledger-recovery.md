## 2027-01-01 - Retain native Claude history rows during ledger recovery
<!-- devlog-id: 2027-01-01-native-notice-ledger-recovery -->

### Result

- Keep native Claude notices provisional during an incomplete lookup and
  restore the same row ID when the receipt is readable.

### Why / context

- The ordinary prompt filter excludes system input, so a ledger error erased
  native deliveries from all three history reads.

### Evidence

- Forward, latest and incremental reads each lost a fixture row before the fix.
  All three retain it and recover the verified notice after repair.

### Links

- <https://github.com/sympoies/nils-cli/issues/4803>
