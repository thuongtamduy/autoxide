- Each field of an approval request's `details` may carry `labels`: readable names of the record IDs it holds
  (e.g. the unit behind `org_id` / `org_ids`), only for records the reader may see, read when shown and never stored.
  Modules provide them with `StartContext::record_labels` (unstable tier); the `organizations` module names units.
