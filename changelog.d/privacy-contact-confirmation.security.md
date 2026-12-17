- Module `privacy`: an email address left with a data subject request that is not the subject's own address on
  record (a parent or guardian, staff recording the request, a user making it for a child) must now be confirmed by
  its owner before any news about the request is mailed there. A mail with a link (tenant setting
  `privacy.link.contact_confirmation`) or a code, valid 7 days, goes to the address once (at most 3 per address per
  day for requests not recorded by staff); `POST /api/v1/privacy/request-contacts/confirm` confirms it, and news the request already had is mailed right
  after. An address not confirmed in time is deleted. New event `privacy.request_contact_added` and trait
  `ContactConfirmations` for the module that sends mails; `notifications` sends the confirmation mail.
