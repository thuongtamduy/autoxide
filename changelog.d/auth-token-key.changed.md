- Module `auth`: `AUTOXIDE_AUTH_TOKEN_SECRET` is now optional. When unset, access tokens are signed with a key
  derived from `AUTOXIDE_SECRET_KEY` (or the key the server keeps in its database) instead of a random key made
  at startup, so every server of a deployment accepts the others' tokens and restarts sign nobody out.
