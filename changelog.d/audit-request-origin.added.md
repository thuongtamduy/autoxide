- Module `audit`: each entry recorded during an API request keeps its request id, client IP address and source port
  (`origin` on `GET /api/v1/audit…`, export and MCP; filter `request_id`), as the log of sign-ins and changes required by
  Decree 333/2026/ND-CP Article 16(6). It is kept for the whole retention period, also after the account or tenant is
  deleted, signed so a change shows in the chain check, and IP / port are shown only with the new permission
  `audit.read_origin`. Migration `m0005_request_origin`.
- Module `audit`: fields an event declares with `EventInfo::hashed` are stored only as a SHA-256 hash.
