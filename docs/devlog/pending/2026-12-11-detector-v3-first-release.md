## 2026-12-11 - forge-cli names 1.47.0 as detector 3 first release
<!-- devlog-id: 2026-12-11-detector-v3-first-release -->

### Result

- The test-integrity detector release table maps detector 3 to 1.47.0, the
  first release that ships it, instead of an unreleased 1.46.18.
- The release-mapping unit test uses versions below the running version, so it
  passes both before and after the 1.47.0 version bump.

### Why / context

- The next release is 1.47.0; the old entry named a release that will never
  exist and the old test assertion broke once the crate version left 1.46.x.

### Evidence

- cargo test -p nils-forge-cli --lib detector_version fails with the crate
  temporarily versioned 1.47.0 before the fix and passes after, and passes at
  1.46.17.

### Links

- sympoies/nils-cli#4570
