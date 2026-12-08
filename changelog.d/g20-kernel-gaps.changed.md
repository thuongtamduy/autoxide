- `Throttle::purge` and `OneTimeTokens::purge` delete in batches of a thousand rows, at most ten batches per call,
  instead of one statement over the whole table; a larger backlog is cleared over the following runs.
- The test kit's template database key includes the set of turned-off modules, so a change to it builds a new template.
