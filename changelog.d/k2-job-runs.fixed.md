- Tracked background jobs (`GET /api/v1/kernel/jobs/{id}`, exports, bulk operations) read their row on a connection
  that sees the latest commit, so a job just created no longer answers 404 behind a lagging read replica. Finished
  tracked jobs whose file is gone are deleted after 90 days.
