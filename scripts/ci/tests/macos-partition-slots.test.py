#!/usr/bin/env python3
"""Contract: macOS partition thread and job counts depend on the runner environment."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
WORKFLOW = (ROOT / '.github/workflows/full-validation.yml').read_text()
SELECT = "${{ runner.environment == 'self-hosted' && env.NILS_MACOS_SELF_HOSTED_SLOTS || '2' }}"


def partition_step():
    body = WORKFLOW.split('\n  test_macos_partition_p1:\n', 1)[1].split('\n  test_macos_partition_p2:\n', 1)[0]
    return body.split('      - name: Nextest partition (', 1)[1].split('        run:', 1)[0]


class MacosPartitionSlots(unittest.TestCase):
    def test_threads_and_jobs_share_one_runner_dependent_selection(self):
        step = partition_step()
        for name in ('NILS_CLI_RUNNER_MAX', 'CARGO_BUILD_JOBS'):
            self.assertIn(f'          {name}: {SELECT}\n', step)

    def test_seat_value_is_defined_once_as_eight(self):
        values = re.findall(r'^  NILS_MACOS_SELF_HOSTED_SLOTS: "(\d+)"$', WORKFLOW, re.M)
        self.assertEqual(values, ['8'])

    def test_every_retry_wave_reuses_the_partition_steps(self):
        jobs = [f'test_macos_partition{wave}_p{partition}' for partition in (1, 2)
                for wave in ('_retry', '_retry2', '_retry3')] + ['test_macos_partition_p2']
        for job in jobs:
            body = WORKFLOW.split(f'\n  {job}:\n', 1)[1].split('\n  macos_', 1)[0]
            self.assertIn('    steps: *macos_partition_steps\n', body, job)


if __name__ == '__main__':
    unittest.main()
