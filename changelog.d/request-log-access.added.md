- Request log: each row records how the caller entered the tenant (`access`: `direct`, `delegation`, `support`;
  `access_id`: the delegation or support grant) and the "view as" session (`view_session_id`). Filter
  `GET /api/v1/kernel/devtools/requests` and the MCP tool `kernel.request_log` by `access_id` or `view_session_id`
  to see every call made under one support grant or one session; these calls are logged even when
  `AUTOXIDE_REQUEST_LOG_READS` skips successful reads.
- Responses to a request made in a "view as" session carry `Autoxide-View-As: <session id>` (exposed to browsers
  by CORS).
