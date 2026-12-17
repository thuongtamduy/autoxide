- Module `mail`: a sender can mark a mail's recipient private (`Mail::private_recipient()`). The mail log then shows
  `recipient: null` for it, the `email` filter of `GET /api/v1/mail/messages` (and the MCP tool, GraphQL) never matches
  it, and the raw address is kept out of the job queue and deleted once the mail is sent or given up on. Such a mail
  takes no `cc` / `bcc`.
- CI checks the Prometheus scrape configuration (`promtool check config`) and the Kubernetes manifests
  (kubeconform, strict, Kubernetes 1.35 to 1.37).
