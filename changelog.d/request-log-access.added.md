- Request log: each row records how the caller entered the tenant (`access`: `direct`, `delegation`, `support`;
  `access_id`: the delegation or support grant) and the "view as" session (`view_session_id`). Filter
  `GET /api/v1/kernel/devtools/requests` and the MCP tool `kernel.request_log` by `access_id` or `view_session_id`
  to see every call made under one support grant or one session; calls under a delegation, a support grant or a
  "view as" session are logged even when `AUTOXIDE_REQUEST_LOG_READS` skips successful reads.
- Authenticated responses in a "view as" session carry `Autoxide-View-As: <session id>` (exposed to browsers by
  CORS) once the authenticating module names the session (`Principal::in_view_session`).
