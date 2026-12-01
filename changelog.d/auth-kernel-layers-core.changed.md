- `auth`: every query of the module (sessions, roles and the signed-in hot path, users, SCIM, OIDC, guardrails, support
  access, delegations, sandboxes, invitations, phone sign-in, password reset, email verification and reports, login
  links, cleanup, the TOTP data upgrade) runs on the kernel `db` layer (`#[derive(Record)]`, tenant handles). No change
  to the API, error codes or schema. Setting up TOTP again while another request confirms it no longer removes the
  confirmed device: it answers `auth.mfa_already_enabled`.
