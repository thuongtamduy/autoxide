- Kernel: the report of `POST /tenants/{id}/erase` (`tables`, `rows`) counts the rows each deletion removed; data keys
  kept for retained tables are no longer counted as deleted. A data key created while the tenant is being erased can
  no longer slip in between the check and the commit on Postgres.
