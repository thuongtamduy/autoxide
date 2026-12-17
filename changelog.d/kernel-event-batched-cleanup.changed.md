- Kernel events: the retention clean-up of `<module>_events` and of the per-subscriber retry table deletes at most 1,000
  rows per statement, so the first clean-up after a long pause does not hold SQLite's single writer.
