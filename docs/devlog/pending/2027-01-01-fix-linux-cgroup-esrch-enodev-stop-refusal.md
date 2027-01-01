## 2027-01-01 - Handle procfs ESRCH and in-flight ENODEV scope unlinks during Linux teardown
<!-- devlog-id: 2027-01-01-fix-linux-cgroup-esrch-enodev-stop-refusal -->

### Result

- Treat ESRCH while reading /proc/<pid>/cgroup as process absence (matching
  /proc/<pid>/stat), filter by cgroup path before reading stat during cgroup
  membership scans, and poll the pinned scope directory fd on ENODEV or ENOENT
  from cgroup.kill until the in-flight rmdir unlink completes or times out.

### Why / context

- Parallel Linux test runs and real idle sessions hit
  session-termination-failed / verification-failed during stop when unrelated
  host processes exited mid-read (ESRCH), when repeated full /proc scans
  exceeded the 1s verification deadline, or when cgroup.kill returned ENOENT
  (cgroup_kn_lock_live on a dying scope) or ENODEV (deactivated kernfs node)
  before directory unlink finished.

### Evidence

- Unit tests reaped_process_cgroup_descriptor_is_absent_not_unverified,
  enodev_waits_for_in_flight_scope_unlink_and_fails_closed_otherwise, and
  cgroup_kill_enoent_and_enodev_poll_in_flight_removal_while_other_errors_fail_closed
  pass; repeated parallel stress runs of agy::resume_tests with retries
  disabled dropped from 47/270 failures to 0/503 at -j 4 and 0/540 at -j 16.

### Links

- Refs #5370
