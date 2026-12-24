- Module `organizations`: a unit waiting for approval can be rejected (`POST /units/{id}/status` with `archived`); units are
  found by name or code in the shared search (`GET /api/v1/kernel/find`, kind `organizations.unit`) and exported as CSV
  (exporter `organizations.units`), each limited to the caller's units; `GET /unit-types/{code}` and
  `GET /units/{id}/settings/{key}` return one record with its `ETag`.
- Modules `organizations` and `privacy`: `If-Match` (MCP: `version`) on the changes and deletions that lacked it: groups,
  unit types and unit settings; dossiers, requests, purposes and their notices. The MCP tools `update_unit`, `update_group` and
  `set_controller_profile` take `version`.
- Module `privacy`: `PUT /privacy/controller` takes `If-None-Match: *` ("I saw no profile yet").
- Module `privacy`: CSV exports of the request register (`privacy.requests`) and of the breach register
  (`privacy.breaches`); event `privacy.request_assigned` when a request is given to a staff member.
- Module `audit`: the hash chain of every tenant is checked once a week on its own (job `audit.scheduled_check`), and the event
  `audit.chain_broken` tells when a check finds it broken.
