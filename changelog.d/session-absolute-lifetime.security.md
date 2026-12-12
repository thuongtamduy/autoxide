- Module `auth`: sign-in sessions now have an absolute lifetime counted from the sign-in that started them,
  `AUTOXIDE_AUTH_SESSION_MAX_DAYS` (default 30 days, NIST SP 800-63B-4 AAL1); a tenant can only shorten it with
  the setting `auth.session_max_days`. Refreshing no longer extends a session past it: new refresh and access
  tokens expire at that point, and a later refresh answers `401 auth.session_expired` and ends the session.
  The limit also applies to re-authentication and to live-session checks, and the event `auth.session_expired` records
  a session that reached it.
