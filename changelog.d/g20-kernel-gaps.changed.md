- `Throttle::purge` and `OneTimeTokens::purge` delete in batches of a thousand rows instead of one statement over the
  whole table. The hourly limiter clean-up now needs the per-tenant key `(tenant_id, key)`: a `<module>_throttle`
  table not yet upgraded per tenant (`throttle::tenant_table`) is skipped with a warning.
- The test kit's template database key includes the set of turned-off modules, so a change to it builds a new template.
