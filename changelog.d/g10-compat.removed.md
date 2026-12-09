- Kernel: `TenantSetting::formerly` and `TenantSetting::former_name`. A renamed per-tenant setting is read, set and
  removed only under its current name; a value stored under an old name is no longer read.
- Kernel: `IdentityVerifier::verify_callback(&axum::http::HeaderMap, …)` and the default of
  `verify_signed_callback`. An identity provider connector must implement `verify_signed_callback`; there is no
  path that accepts a callback without the connector checking its signature.
