- When every way into an account is cut because a stranger may have held it (`auth.access_revoked` with reason
  `locked_out` or `recovered`), the account's web push subscriptions and mobile device tokens are removed; the owner
  registers them again after signing in.
