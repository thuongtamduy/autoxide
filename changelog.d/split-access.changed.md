- Splitting a tenant keeps every ban that binds a person with a role on both sides, at the new tenant and at the old one,
  and the plan names each sign-in provider the new tenant gets turned on; see "After a split" in `docs/OPERATIONS.md`.
- The first confirmation of an account's email from a link opened without being signed in to it hands the account to the
  mailbox owner, for every account and no longer only for self-registered ones: the password, sessions, passkeys, API keys,
  linked providers, approved apps, SCIM tokens, phone number and identity check set up before are removed and a mail to
  choose a password is sent. TOTP stays. Opened while signed in, nothing is removed; the mail says so.
