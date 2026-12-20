- Module `privacy`: email addresses of data subjects, request contacts and request-link asks follow the server's one
  email rule (as accounts, mail and notifications do): an address it refuses is a validation error with code `email`,
  `email_mixed_scripts` or `email_confusable` (it was `format` for subjects). A subject registered earlier with an
  address the rule now refuses keeps its id but can no longer be found or registered by that address.
