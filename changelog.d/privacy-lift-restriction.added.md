- Module `privacy`: `POST /api/v1/privacy/requests/{id}/lift` and MCP tool `privacy.lift_privacy_restriction` lift a
  completed `restrict` / `object` request with a reason (`privacy.requests.manage`); the request becomes `lifted` and
  `privacy.processing_resumed` is emitted. Request events carry `lifted_at` / `lifted_by`. After an account deletion,
  every request of that person has `subject_deleted_at` set (and `resolution` "The account and its data were
  deleted.") and can no longer be lifted (`409 privacy.request_subject_deleted`).
