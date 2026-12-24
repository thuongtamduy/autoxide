- `GET /api/v1/kernel/find` without `org_id` finds records for people who hold a permission only at some units; it used to
  leave those types out unless they held it at the root unit.
