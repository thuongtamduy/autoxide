- Module `auth`: the tenant setting `auth.session_days` is renamed `auth.session_idle_minutes` (5 to 525600 minutes),
  so a tenant can end idle sessions after an hour. Values already set are converted (days × 1440) when the server
  upgrades; nothing to do.
