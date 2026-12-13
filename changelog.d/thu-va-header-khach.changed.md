- Multi-tenant: with a credential, an `Autoxide-Tenant` header naming a tenant that does not exist answers `403`
  with code `tenant_mismatch`, like a tenant the caller cannot enter; only platform staff with
  `kernel.tenants.operate` still get `404` `tenant_not_found`.
- Module `notifications`: email sent to a user account is linked to that account in the `mail` log
  (`Mail::to_user`), so it is part of the person's data export and is deleted with the account.
