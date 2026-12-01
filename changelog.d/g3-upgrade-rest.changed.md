- `autoxide upgrade` backs up only the tenant databases that still have pending migrations (the main database always),
  so running it again after some tenant databases failed does not back up again those already upgraded; it also
  checks each tenant database against the release table (too old, or a manual step not confirmed), not only the main
  database.
