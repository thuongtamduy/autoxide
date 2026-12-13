- Module `privacy`: `POST /api/v1/privacy/requests/{id}/lift` and MCP tool `privacy.lift_privacy_restriction` lift a
  completed `restrict` / `object` request with a reason (`privacy.requests.manage`); the request becomes `lifted` and
  `privacy.processing_resumed` is emitted.
