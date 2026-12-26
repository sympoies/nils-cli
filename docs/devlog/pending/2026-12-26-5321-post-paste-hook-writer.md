## 2026-12-26 - Wait for the post-paste hook writer before its fixture is removed
<!-- devlog-id: 2026-12-26-5321-post-paste-hook-writer -->

### Result

- The post_paste hook-writer test now spawns its writer as a child of the test,
  records whether the ingress fence was already held at its probe, keeps that
  fence until the Enter has been sent, fails when the probe never happens or
  reports the fence free, and reaps the writer before its temporary directory
  is dropped.
- Repeated tempdir probe runs leave nothing behind: 20 of 20 runs of the single
  test and 5 of 5 runs of the prompt_composer group.

### Why / context

- The writer created its marker after acquiring the shared ingress fence, which
  the delivery holds exclusively from before the paste until it returns. The
  write therefore landed after remove_dir_all had listed the fixture and before
  the final rmdir, the rmdir failed with ENOTEMPTY, and TempDir::drop discarded
  the error, so the required check agent-session tempdir probe reported a
  leftover directory while every test passed.
- The old fixture also let its 0.5 s wait expire silently, so the test could
  reach its assertions without the scenario its name describes.

### Evidence

- Measured on the unfixed fixture: a non-blocking probe raised BlockingIOError
  168 us after the delivery was past the paste and the blocking acquire
  returned 461 ms later, when the delivery released. The writer waits on the
  fence, it cannot hold it across the delivery.
- With the reproduction window widened on purpose, the unfixed fixture left a
  directory behind on 8 of 8 probe runs and the probe exited 1; the fixed
  fixture with the same widening was clean on 12 of 12.
- Removing only the reap from the fixed fixture does not bring the leak back,
  because the marker is written before the writer blocks. Both halves of the
  change matter.
- The writer holds the fence until the Enter is sent. Mutating the delivery to
  drop its retained fence right after the paste, which is the defect an earlier
  change fixed, fails the test on 5 of 5 runs with send-provider-event-pending
  when the writer holds the fence, and passes 5 of 5 when it releases the fence
  the moment it takes it. Holding is not what leaked: the write moved out of
  the removal window, so the hold sits outside it.

### Links

- Refs sympoies/nils-cli#5321
- Refs sympoies/nils-cli#5265
