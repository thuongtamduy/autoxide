- Modules `media` and `conversations`: every background job and operator command that reaches other tenants (trash,
  orphan and direct upload clean-ups, `media.refresh_variants`, `media.bench_seed`, conversation and recording
  retention, call-back expiry, recordings of a deleted account while the module is turned off) now names a declared
  cross-tenant reason (`Manifest::cross_tenant`), counted in `kernel_cross_tenant_access_total`.
