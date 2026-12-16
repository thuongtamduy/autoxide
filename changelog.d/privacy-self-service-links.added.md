- Module `privacy`: a person without an account sees where their requests stand with the token of their request link
  (`POST /api/v1/privacy/subject-requests/status`: kind, status and dates only), and asks for a new link by email
  (`POST /api/v1/privacy/subject-requests/links`, always `202`; the address is looked up by a background job and the
  mail sent by `notifications`, kinds `notifications.privacy_request_link` / `notifications.privacy_request_token`).
  New tenant setting `privacy.link.subject_request`, event `privacy.request_link_requested`, trait
  `api::RequestLinks`, migration `m0009_request_links`.
