- Module `privacy`: staff can confirm the email address left with a data subject request for its owner, with a
  reason (`POST /api/v1/privacy/requests/{id}/contact/confirm`, MCP tool `confirm_privacy_request_contact`,
  `privacy.requests.manage`; an AI agent's call waits for approval). News of the request, including an extension or
  closing told before, is then mailed there. Requests now show `contact_status` (`pending`, `confirmed`, `on_record`)
  with when and by whom it was confirmed; the address itself is never returned.
