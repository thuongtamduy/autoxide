- Kernel events: an event whose tenant cannot be read for the moment (database hiccup, placement not opened yet) is
  postponed instead of being marked failed for good; only an event of a tenant that does not exist is dropped.
  Events and per-subscriber retries in the dead-letter queue are deleted after 90 days.
