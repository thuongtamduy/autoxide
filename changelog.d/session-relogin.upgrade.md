- Sign in again after upgrading: access tokens issued by earlier releases are rejected with `401 auth.invalid_token`
  (they lack the session and tenant claims the verifier now requires). Accounts, passwords, API keys and data are
  unchanged; only the sign-in has to be repeated.
