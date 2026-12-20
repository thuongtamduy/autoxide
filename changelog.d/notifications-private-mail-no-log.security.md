- Module `notifications`: notifications of module `privacy` to a raw address — a person without an account or a
  guardian (a data request's outcome, a request link or token, a contact address confirmation) — no longer leave a row
  in the send log: they go straight to module `mail` as private-recipient mail (its log `GET /mail/messages` shows no
  recipient, and filtering it by `email` does not find them). Readers of the send log or of a tenant data export cannot
  tell whether an address is on file. An upgrade migration deletes such rows written earlier. A failed outcome or
  contact notice still makes the event retry; with no mail sender installed the notice is dropped with a log warning.
