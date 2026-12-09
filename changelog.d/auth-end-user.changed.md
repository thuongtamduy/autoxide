- Accounts without permissions of a tenant are now "end users" instead of "customers": realm
  `end_user` (was `customer`, `Realm::EndUser` and `Principal::end_user` in the kernel), endpoints
  `/api/v1/auth/end-users` (were `/customers`), permissions `auth.end_users.read` and
  `auth.end_users.manage`, tenant setting `auth.end_user_registration`, error codes
  `auth.end_user_not_found`, `auth.end_user_registration_closed`, `auth.view_as_consent_end_user_only`,
  and the OpenAPI flag `x-end-users` (was `x-buyers`). A migration renames stored values.
