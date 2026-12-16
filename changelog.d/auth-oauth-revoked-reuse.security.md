- Module `auth`: an already used (rotated) refresh token of an MCP / OAuth client sent again after the approval was
  revoked (by the person, an administrator, a sign-out everywhere) now alerts the person who approved the client, once
  per approval; the client's newest refresh token sent after a revocation does not. `auth.oauth_refresh_token_reused`
  gains `after.already_revoked`. Only a hash of each refresh token of a revoked approval is kept, until the token would
  have expired (migration `m0010_oauth_revoked_tokens`).
