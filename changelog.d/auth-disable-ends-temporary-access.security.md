- Auth: disabling an account, locking every way into it (including when someone claims the account through a
  sign-in link, email verification, registration or SCIM approval, or when SCIM changes its email), or deactivating it
  through SCIM now ends its activated eligible roles and withdraws the record shares made with them, as deleting the
  account does. Activating an eligible role on a disabled account fails with `auth.user_disabled`.
