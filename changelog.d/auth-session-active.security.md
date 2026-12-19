- Module `auth`: work that writes as a person and was started from a sign-in session (bulk imports, mail sent on
  their behalf) stops at its next check once that session is signed out, revoked or reaches its absolute lifetime
  (`Authenticator::session_active`). A session that only expired from inactivity keeps such work running for up to
  7 days, after which its tokens are cleaned up.
