- Module `auth`: tenant setting `auth.require_mfa` (default `false`; changing it needs a recent sign-in). `true` makes
  every staff account need two-step sign-in before any of its roles gives a permission, as if every role had
  `requires_mfa`; end users and service accounts are not affected.
