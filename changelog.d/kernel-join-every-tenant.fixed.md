- Kernel `db` layer: `Find::join` and `Find::left_join` on a handle over every tenant (`all_tenants`, background jobs)
  now only match a joined row of the same tenant as the row it joins (`S.tenant_id = A.tenant_id` in `ON`). Before, a
  row of another tenant carrying the same ID could match.
