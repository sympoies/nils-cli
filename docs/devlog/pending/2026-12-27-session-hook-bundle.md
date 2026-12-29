## 2026-12-27 - Identify the hook bundle of a running session
<!-- devlog-id: 2026-12-27-session-hook-bundle -->

### Result

- Local list JSON reports the verified hook path and nils-cli version for the
  current launch. Unverified sessions remain visible with a null bundle.

### Why / context

- The CLI reading the list can be newer than a session. Capturing the selected
  sibling at launch and rechecking its file identity avoids running commands
  from session records or assigning a stale version to a repointed link.

### Evidence

- Three synthetic CLI tests failed on the absent field before implementation
  and passed after it, covering resume, link movement, invalid probe output and
  privacy.

### Links

- <https://github.com/sympoies/nils-cli/issues/5290>
