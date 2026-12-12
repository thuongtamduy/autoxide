- Module `auth`: the MCP tools `create_invitation` and `resend_invitation` take an optional `language` (`en`, `vi`,
  or an `Accept-Language` value) for the mail; without it the mail uses the caller's account language, else
  English (REST without `Accept-Language` always sends English). `create_invitation` always sent English before.
