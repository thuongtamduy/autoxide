- `analytics`: a server-side event (for example an order paid) delivered after the raw events of its day had expired
  no longer replaces that day's stored totals with a count of one; such events are dropped. A server-side event that
  arrives a few days late is now counted (its day is rolled up again). The same event delivered twice at the same
  time is recorded once on PostgreSQL too, without scanning the raw events of the tenant.
