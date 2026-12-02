- Kernel: `TenantSetting::formerly` and `TenantSetting::former_name`. A renamed per-tenant setting is read, set and
  removed only under its current name; a value stored under an old name is no longer read.
- Kernel: `IdentityVerifier::verify_callback(&axum::http::HeaderMap, …)` and the default of
  `verify_signed_callback`. An identity provider connector must implement `verify_signed_callback`; there is no
  path that accepts a callback without the connector checking its signature.
- Module `forms`: `GET /api/v1/forms/{id}/submissions/export` (the synchronous CSV export). Export with
  `POST /api/v1/forms/{id}/submissions/exports`; pick submissions with `{"ids": [...]}` in its body (1 to 200 ids)
  instead of the old `ids` query parameter.
