- Module `auth`: failed password sign-ins leave a trace tied to the account: event `auth.sign_in_failed` for each wrong
  password of an existing account, `auth.login_throttled` when the failures lock sign-in, a log line with the user id,
  and the metric `auth_login_failures_total{reason}` (`wrong_password`, `throttled`, `busy`). Responses are unchanged.
