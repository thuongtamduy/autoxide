- Modules `privacy` and `notifications`: an ask for a request link by email (`POST /api/v1/privacy/subject-requests/links`)
  whose address matches no data subject now gets a mail too, saying the address cannot be used to get a link
  (`notifications.privacy_request_none`), so a matched and an unmatched ask leave the same traces in every table, the
  mail queue and the logs (on a server with no shared SMTP server, the tenant's own SMTP server still sees which mail
  it is). At most 60 asks per hour are taken for a whole tenant; beyond that the answer is
  `429 privacy.request_link_busy` with `Retry-After`, the same for every address. `privacy::api::RequestLinks::request_link_mail` returns `RequestLinkReply` (`Link` or
  `NoRecords`) instead of a bare `RequestLinkMail`; unmatched asks are kept for the same day as matched ones
  (`privacy_request_link.resolved_at`).
