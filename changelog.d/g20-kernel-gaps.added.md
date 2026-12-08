- Kernel: `TenantDirectory::resolve_link_token(&reason, request, token)` finds the tenant of a token in an email link
  under a declared cross-tenant reason; `UpgradeContext::sweep_all_tenants(&reason)` sweeps every tenant in a data
  upgrade under a reason the module declares; `AllTenants::write_with_retry` reruns a sweep's write on a passing
  conflict; `Throttle::purge` takes a handle of `db` (e.g. the write transaction of a declared sweep).
- Test kit: `tenant_directory(&database, &manifest)` and `TestApp::tenant_directory(&manifest)` build the door to
  other tenants a module gets at start, accepting only the reasons its manifest declares;
  `UpgradeContext::declared_by(&manifest)` does the same for a data upgrade under test.
