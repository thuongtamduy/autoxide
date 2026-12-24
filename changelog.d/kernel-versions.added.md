- A command that creates a record the first time and replaces it afterwards can take `If-None-Match: *` ("I saw no record
  yet"; `autoxide_kernel::unstable::version::Precondition`): an AI agent asking for approval is bound to it as to
  `If-Match`, and a record created meanwhile answers 412 `kernel.approval_outdated`.
- `DELETE` of `kernel/plans/{plan}`, `kernel/settings/{name}`, `kernel/tenants/{id}/settings/{name}` and
  `kernel/tenants/{id}/plan` take `If-Match`. A tenant setting and a tenant's plan carry `version` to send there.
- MCP tools `kernel.update_plan`, `kernel.delete_plan`, `kernel.remove_tenant_plan`, `kernel.delete_setting` and
  `kernel.delete_setting_of_tenant` take `version`; every tool's `version` also accepts the record's `updated_at`.
- `kernel.list_tenants` (MCP) takes every filter of `GET /api/v1/kernel/tenants`, and `expand`.
- Events `kernel.import_finished` and `kernel.export_finished` carry `requested_by`, the person who started the run.
- Events say whether the call came through MCP (`Actor::via_mcp`), whatever the credential, and the audit log shows it as
  `details.access.via: "mcp"`: a change an agent made with a person's own session no longer looks like their own hand.
- `autoxide_kernel::unstable::version::{text, expected, require}`: the `version` field of an answer, the `version` parameter
  of a tool, and the check of a locked row against it.
- A person's data export lists the bulk imports they started (`imports`).
