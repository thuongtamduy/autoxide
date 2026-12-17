- Module `privacy`: staff can record that an adult has a legal representative (`PUT /api/v1/privacy/subjects/{id}/representative`,
  MCP `set_subject_representative`); while recorded, only the representative's consent counts and requests are made by them.
- Module `privacy`: anyone can read the notice in use of a purpose without signing in (`GET /api/v1/privacy/notices/{key}`:
  text, version, sensitive flag only); other modules read it with `SubjectConsents::current_notice`.
