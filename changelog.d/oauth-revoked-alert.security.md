- Module `auth`: when a used refresh token of an MCP / OAuth client is sent again, the approval is revoked as before
  and now also records `auth.oauth_refresh_token_reused` and mails the person who approved the client (the client's
  name, never the token; at most one mail per person per hour). The client still gets a plain `invalid_grant`.
