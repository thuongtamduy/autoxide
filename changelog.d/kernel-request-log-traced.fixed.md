- Kernel: when the request log queue is full, a row for support access or "view as" waits up to 5 seconds in the
  background (at most 1,000 rows at once) instead of being dropped; if it still cannot be queued it counts in
  `kernel_request_log_traced_dropped_total` and logs a warning.
