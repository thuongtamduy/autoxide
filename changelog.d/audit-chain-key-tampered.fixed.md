- Audit: when an audit chain key or checkpoint key row was edited by hand in the database (so it no longer opens), the
  chain check (`autoxide doctor`, the verification job, `GET /api/v1/audit/verification`) reports the chain as `broken`
  with that reason instead of failing with an internal error; the verification job stores that result even when it
  cannot sign it. The kernel reports a data key that does not open with the stable code `kernel.data_key_unreadable`.
