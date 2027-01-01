## 2027-01-01 - Guard the shared gate progress file and the Linux upgrade-lock background case
<!-- devlog-id: 2027-01-01-gate-progress-lock-test-gaps -->

### Result

- The gate-resources test fixture environment no longer copies the caller
  NILS_CLI_GATE_PROGRESS, so a suite run inside a shared gate can no longer let
  a nested fixture run overwrite the live holder progress file that waiting
  runs display (Refs #5210).
- A new upgrade-lock regression test proves that a background workload process
  with inherited descriptors that outlives the gate does not retain the main
  lock on the Linux admission branch; the macOS branch stays covered by the
  existing background-helper test (Refs #5219).

### Why / context

- Waiting-run messages show the holder lane read from the shared progress file;
  a fixture writing its own lane name over the caller file misleads every
  waiter about a running gate.
- The upgrade-lock acceptance criteria require a test with a background process
  that outlives the gate; before this change only the macOS admission branch
  had one, and the fixture leak had no test pinning it.

### Evidence

- Before the fix the new regression test failed with AssertionError 'lane
  nils-cli-verification.sh' != 'lane outer'; a full-suite run with
  NILS_CLI_GATE_PROGRESS set to a file containing 'lane outer' changed that
  file before the fix and left it unchanged after.
- A scratch mutation check that passed the inherited lock descriptor to the
  workload made the new Linux-branch assertion fail, showing it detects a
  leaked descriptor; the unmodified admission code passes.
- python3 scripts/ci/tests/gate-resources.test.py -v passed all 46 tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/5210>
- <https://github.com/sympoies/nils-cli/issues/5219>
