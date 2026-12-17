- Module `auth`: `AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS` is replaced by `AUTOXIDE_AUTH_SESSION_IDLE_MINUTES` (the same idle
  lifetime of a session, in minutes, 5 to 525600; default 43200 = 30 days), so it can be set below a day. The server
  refuses to start while the old variable is set and says the value to use (days × 1440).
