- Audit: when an audit chain key row was edited by hand in the database (its retirement changed, so it no longer opens),
  the chain check (`autoxide doctor`, the verification job, `GET /api/v1/audit/verification`) reports the chain as
  `broken` with that reason instead of failing with an internal error. The kernel reports a data key that does not open
  with the stable code `kernel.data_key_unreadable`.
