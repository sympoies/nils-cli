#!/usr/bin/env python3
"""Contract: macOS partition thread and job counts depend on the runner environment."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
WORKFLOW = (ROOT / '.github/workflows/full-validation.yml').read_text()
SELECT = "${{ runner.environment == 'self-hosted' && env.NILS_MACOS_SELF_HOSTED_SLOTS || '2' }}"


def partition_step():
    body = WORKFLOW.split('\n  test_macos_partition:\n', 1)[1].split('\n  macos_retry_plan:\n', 1)[0]
    return body.split('      - name: Nextest partition (instrumented)\n', 1)[1].split('        run:', 1)[0]


class MacosPartitionSlots(unittest.TestCase):
    def test_threads_and_jobs_share_one_runner_dependent_selection(self):
        step = partition_step()
        for name in ('NILS_CLI_RUNNER_MAX', 'CARGO_BUILD_JOBS'):
            self.assertIn(f'          {name}: {SELECT}\n', step)

    def test_seat_value_is_defined_once_and_at_least_two(self):
        values = re.findall(r'^  NILS_MACOS_SELF_HOSTED_SLOTS: "(\d+)"$', WORKFLOW, re.M)
        self.assertEqual(len(values), 1)
        self.assertGreaterEqual(int(values[0]), 2)

    def test_retry_partitions_reuse_the_same_steps(self):
        self.assertIn('steps: *macos_partition_steps', WORKFLOW)


if __name__ == '__main__':
    unittest.main()
