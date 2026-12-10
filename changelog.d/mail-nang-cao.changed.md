- Module `mail`: in a bounce record, `first_bounced_at` / `last_bounced_at` are now `first_seen_at` /
  `last_event_at`, `last_code` is `null` for an address that never bounced, and `complaints`,
  `last_complaint_at` and `suppressed_reason` are new.
