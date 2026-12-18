- Module `mail`: a sender can mark a mail's recipient private (`Mail::private_recipient()`). The mail log then shows
  `recipient: null` for it, the `email` filter of `GET /api/v1/mail/messages` (and the MCP tool, GraphQL) never matches
  it, and the mail itself (raw address, subject, body) is kept out of the job queue and deleted once it is sent or
  given up on; a mail still waiting for the tenant's send limit is kept however long it waits. A hard bounce or spam
  complaint of such a mail does not enter the bounce list (whose times would match the log row): it blocks later
  private mail to that address by a keyed hash no API lists. Such a mail takes no `cc` / `bcc`.
- CI checks the Prometheus scrape configuration (`promtool check config`) and the Kubernetes manifests
  (kubeconform, strict, Kubernetes 1.35 to 1.37).
