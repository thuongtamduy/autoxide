- Module `conversations`: the daily retention job no longer resets the customers' daily call limit
  (`AUTOXIDE_CONVERSATIONS_CALLS_PER_DAY`) by deleting its counters after one hour; the kernel's hourly clean-up of
  limiter rows older than 25 hours is enough.
- Modules `media` and `conversations`: clean-up jobs read what they will delete from the primary database, so a
  lagging read replica can no longer make them skip a tenant for a day or loop over rows already deleted.
