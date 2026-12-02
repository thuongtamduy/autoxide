- Module `auth`: the on/off settings `AUTOXIDE_AUTH_OIDC`, `AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS`,
  `AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION` and `AUTOXIDE_AUTH_OAUTH_ALLOW_PRIVATE_NETWORKS` now ignore spaces around
  `true` / `false`, like every other boolean setting.
- Boolean settings of the kernel (`AUTOXIDE_BACKUP_INCLUDE_FILES`, `AUTOXIDE_EVENTS_STREAM`) and of modules `auth`,
  `media` (including `AUTOXIDE_MEDIA_AVIF`), `content`, `customers` and `analytics` now ignore spaces around `true` /
  `false` as every other boolean setting does; the accepted values are otherwise unchanged.
