- Kernel: the error code of background work whose person can no longer act (account deleted or locked, entered
  from another tenant) is now `actor_revoked` (constant `ACTOR_REVOKED`), no longer `access_revoked`, which read like
  the event `auth.access_revoked`. Work that writes as a person, started from a sign-in session, also fails with it
  once that session ended, when the authenticator answers the new `Authenticator::session_active`.
