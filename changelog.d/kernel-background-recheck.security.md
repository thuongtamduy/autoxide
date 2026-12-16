- Bulk imports and mails sent on someone's behalf check again, before each batch of an import and when the mail is
  sent, that the person may still act: an account deleted or locked, a revoked API key or OAuth grant, or a lost
  importer permission stops the import before the next batch (`failed` with `access_revoked` or
  `permission_revoked`) and fails the mail (`failure` `access_revoked`, was `mail.attachment_unavailable`). A server
  where no module publishes `Authenticator` refuses this work, and callers who entered from another tenant (delegation,
  support) can no longer start a bulk import.
