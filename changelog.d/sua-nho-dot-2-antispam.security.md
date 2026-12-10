- Module `auth`, with `AUTOXIDE_AUTH_ANTISPAM=true`: the public account forms (creating an account, asking for a
  password reset or a sign-in link, accepting an invitation without signing in) are limited per network block
  each hour (`AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR`, 30), and per email when
  `AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR` is set (off by default: anyone can send someone else's email).
  Beyond the limit they answer 429 `auth.form_rate_limited` with `Retry-After`. Before, a form token cost a bot
  one more `GET` per request unless the ALTCHA challenge was on.
