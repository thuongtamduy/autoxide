- Module `privacy`: consent of people without an account. A subject is an email address, phone number, contact id or
  user id (`POST /api/v1/privacy/subjects/resolve`); emails and phone numbers are normalized and kept only as a
  per-tenant keyed hash, never returned. Staff record and read their consents under `/api/v1/privacy/subjects/{id}`,
  export them and erase them (`privacy.subject_erased`); other modules use `api::SubjectConsents`. A signed token puts a
  withdrawal link in mails (`POST /api/v1/privacy/withdrawals`, no sign-in, can only withdraw). MCP tools mirror the
  endpoints.
- Module `privacy`: children's consent (Law 91/2025/QH15 Article 24, Decree 330/2026/ND-CP Article 60). With a birth
  date recorded (`PUT /api/v1/privacy/subjects/{id}/birth-date`), a child's consent counts only with a parent's or
  guardian's (`guardian` on the consent), and from the age set by law with the child's own as well. The age thresholds
  are rules with an effective date (`children` in `GET /api/v1/privacy/rules`). A withdrawal by anyone ends both
  consents. Consent answers show `requires`, `guardian_granted` and the history shows `party`.
- Module `privacy`: `privacy.consent_recorded` now carries `subject_id`, `subject_kind` and `party`; `user_id` is
  `null` for a person without an account.
