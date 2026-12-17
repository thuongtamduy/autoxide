- Module `auth`: work that writes as a person and was started from a sign-in session (bulk imports, mail sent on
  their behalf) stops at its next check once that session is signed out or revoked (`Authenticator::session_active`).
