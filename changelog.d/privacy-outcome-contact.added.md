- Module `privacy`: a request can carry `contact_email` (REST and MCP) so a person without an account, or a parent or
  guardian, is told when it is extended or closed; the address is kept for 24 hours after the request closes, never
  returned or put in an event. New `autoxide_privacy::api::OutcomeRecipients` and `api::request_outcome` for modules that
  send the notice.
