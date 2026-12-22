- Kernel (stable): `access::AccountVerification::identities` tells a module whether and how the identity of an account
  was verified (`IdentityVerification`: method, provider, time, by the owner or not), never who the person is. Methods
  (`IdentityMethod`): electronic identification account (VNeID level 1 or 2), identity card chip, digital signature,
  staff check, or one the module names. `access::IdentityRecorder` lets a module that connects an identity provider
  record and remove verifications. Modules that implement `AccountVerification` need no change: `identities` has a
  default body answering "not verified".
- Module `auth` provides both. `GET /api/v1/auth/me/identity-verification`, `GET` and `DELETE
  /api/v1/auth/users/{id}/identity-verification` (permissions `auth.identity_verifications.read` and
  `auth.identity_verifications.manage`), the same as MCP tools, and the events `auth.identity_verified` and
  `auth.identity_verification_removed`. The personal data export includes it.
- Module `auth`: staff with `auth.identity_verifications.verify` record that they compared a user's identity documents
  with the person (`PUT /api/v1/auth/users/{id}/identity-verification/in-person`, MCP `verify_user_identity_in_person`).
  Only the kind of document, the time and the staff member are kept. Every other method needs a module that connects a
  provider: see `docs/guides/identity-verification.md`.
- Test kit: `FakeAccountVerification` also implements `IdentityRecorder`, with `set_identity` and `remove_identities`.
