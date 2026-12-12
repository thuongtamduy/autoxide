- Errors for AI agents: a path parameter of the wrong type answers `400 invalid_path_parameter` that keeps the
  parameter name, the value and the reason, in English and in Vietnamese. A JSON body field of the wrong type or format
  is reported in `errors[]` with its `field` (`invalid_body`; the first wrong field only). A missing `current_password`
  now says a `reauth_token` can be used instead. `auth.invalid_token` says the access token or API key is not valid.
  `/llms.txt` says REST errors carry `detail` (MCP: `message`).
