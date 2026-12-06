- Auth: a request that needs a permission held back because its role requires two-step sign-in and the account has
  not turned it on yet is now refused with `403` code `mfa_enrollment_required` (naming the permission) instead of
  `permission_denied`.
