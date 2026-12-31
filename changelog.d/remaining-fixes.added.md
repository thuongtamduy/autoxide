- Kernel: `TenantSettings::get_locked` reads a tenant setting inside a write transaction and holds it until the
  transaction ends, for a module that must not miss a save of that setting made at the same moment.
- Kernel: an error that says when to send the request again (`Error::with_retry_after`) is not kept as the result of
  its `Idempotency-Key`. `JobContext::release_unique_key` and `JobContext::is_first_run` let a runner that did not do
  its work free the unique key of the job.
