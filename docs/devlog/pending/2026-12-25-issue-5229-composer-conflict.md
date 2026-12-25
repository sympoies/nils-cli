## 2026-12-25 - Guarded Claude sends keep a composer conflict
<!-- devlog-id: 2026-12-25-issue-5229-composer-conflict -->

### Result

- A readable composer conflict in a guarded Claude send is now terminal: no
  later Enter, first or retry, is sent

### Why / context

- The settle read and the idle-boundary multi-line read could see changed input
  and then forget it, so a later failed pane read let Enter through

### Evidence

- Three tests failed on the previous code because Enter was sent, and pass with
  the fix

### Links

- <https://github.com/sympoies/nils-cli/issues/5229>
