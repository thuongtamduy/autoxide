- The job worker and the event dispatcher keep working for every other placement when one placement's own
  database cannot be opened or fails a query: that placement is skipped and retried after a wait (5 seconds,
  doubling up to 5 minutes), logged once per try and counted in `kernel_placement_failures_total`. Errors of
  the control database still stop the round as before.
