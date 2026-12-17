- Module `notifications`: mails of module `privacy` sent to a person without an account or to a guardian (a data
  request's outcome, a request link, an address confirmation) are marked private for module `mail`: its log
  (`GET /mail/messages`) shows no recipient for them, and filtering it by `email` does not find them.
