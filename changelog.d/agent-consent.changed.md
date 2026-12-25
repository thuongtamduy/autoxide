- Module `privacy`: a consent an AI agent records (`granted: true`, for someone else or for its owner) waits for a person's
  approval in REST and GraphQL; the MCP tools `set_my_consent`, `record_user_consent` and `record_subject_consent` record
  only refusals and withdrawals (`privacy.consent_approval_required`, `approval_required`). A withdrawal never waits. People
  using REST themselves see no change.
- Module `privacy`: a withdrawal link opened by a person who never answered records their refusal once; before, nothing was kept.
