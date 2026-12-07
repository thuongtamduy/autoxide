- Kernel: `IdentityVerifier::verify_signed_callback` takes the receiving tenant first:
  `verify_signed_callback(tenant: TenantId, headers, body)`. A connector whose provider signs something tied to
  the tenant (a per-tenant callback URL, a tenant or account field) must check it matches `tenant` and refuse
  with `callback_invalid()` otherwise.
