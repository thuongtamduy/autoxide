- Kernel: `Authenticator::credential_active` and `Authenticator::session_active` default to `false`, so an
  authenticator that does not implement them refuses background work started with a key or a session; a bulk import
  by someone viewing as another user is refused up front (`actor_revoked`).
