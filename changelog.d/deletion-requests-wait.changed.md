- Module `privacy`: when an account is deleted, the person's open requests to delete, restrict or object close only after every
  module has handled the deletion, and `evidence.account_deleted` lists what the modules still keep (`checked_at`, `remaining`). A
  restriction stays in force (`completed`) for what is kept. Staff cannot close such a request by hand
  (`409 privacy.request_closing_itself`).
- Module `privacy`: a consent sent with a session, API key or OAuth grant that a lock-out of the account just cut is refused
  (`401`), even when the server had already let the request in.
- Module `auth`: the personal data export of someone whose account is not in the tenant (staff of a parent tenant) answers
  `auth: null` with the parts of the other modules, no longer `404`.
