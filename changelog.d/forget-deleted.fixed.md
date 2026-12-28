- `files`: the hourly cleanup no longer skips a row of evidence when two tenants on one database hold the copies of one piece of
  evidence and a page of the cleanup ends between them.
- `files`: a scan that started before a file was asked to be scanned again, and ends after the file was deleted for good, no longer
  opens the evidence kept of it: the evidence itself is scanned.
- `auth`: a split leaves behind the ids of the people who approved an API key or sent an invitation that has ended when their account
  stays with the source tenant, as it does for who recorded an identity check.
