- `kernel.tenant_export_requested` is recorded exactly once per export run, with the requester's full actor: if
  writing it failed when the run was created, the export job writes it before writing any file, and the run fails
  rather than export without it (also when it waited more than 6 days to start).
