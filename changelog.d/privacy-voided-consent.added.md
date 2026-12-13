- Module `privacy`: when an account is locked out because someone else may have held it (`auth.access_revoked`,
  reason `locked_out`), the consents recorded before are voided: a withdrawal with `channel: "voided"` is added to the
  history and `privacy.consent_recorded` is emitted.
