## 2027-01-02 - Keep unverified agy notice envelopes visible in history
<!-- devlog-id: 2027-01-02-agy-notice-reader -->

### Result

- Explicit requests with a valid envelope retain user role and unknown
  authorship on the row and text part.

### Why / context

- Filtering by prefix hid pasted examples and malformed requests. The shared
  parser checks the logical request before whitespace trimming, without
  granting the header any authority.

### Evidence

- An authenticated history regression reproduced an empty page for one complete
  input. Forward and latest checks cover author, class, text and preview
  behavior.

### Links

- Refs #5224
