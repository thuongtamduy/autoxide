- Module `mail`: a sender can mark a mail's recipient private (`Mail::private_recipient()`). Such a mail has no row in
  the mail log (REST, MCP, GraphQL, tenant data export, personal data export): its status lives in a separate log no
  API reads and the tenant data export leaves out. It records no use of the SMTP connection, emits no
  `mail.delivery_failed`, and is never held in a sandbox's fake mailbox, so module `mail` does not tell a tenant
  administrator whether one was sent — except a spam complaint about it (below), and a server with no shared SMTP
  server, where it goes through the tenant's own SMTP server and counts toward the tenant's limit. A hard bounce report naming a mail of the tenant with no log row for the reported address (cleared, or sent
  elsewhere) is ignored. It goes through the server's shared SMTP server when one is configured, even if the tenant set its
  own. The mail itself (raw address, subject, body) is kept out of the job queue and cleared once it is sent or given
  up on. A hard bounce of such a mail does not enter the bounce list: it is counted against a keyed hash no API lists,
  with the same rule as the bounce list (`AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`), and once at the limit blocks later private
  mail to that address (released with the address's bounce record). A spam complaint about it enters the bounce
  list like any complaint, which stops all mail to that address. Such a mail sent to a suppressed address is dropped.
  Such a mail takes no `cc` / `bcc`.
- CI checks the Prometheus scrape configuration (`promtool check config`) and the Kubernetes manifests
  (kubeconform, strict, Kubernetes 1.35 to 1.37).
