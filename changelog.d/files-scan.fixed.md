- `files`: evidence kept of a deleted file remembers which virus scan it waits for (`m0013_evidence_scan`): a clean result opens it
  only when it comes from that scan, a virus found in evidence whose original file is gone closes every copy, and each request to scan
  again queues a scan of its own.
- `files`: evidence that still waits for a scan after a split or a merge, without its original file at the same tenant, is scanned within
  about an hour.
- `files`: on a server without a virus scanner, a file or evidence that waits for a scan nobody has queued becomes `scan_failed`:
  scan it again once there is a scanner.
