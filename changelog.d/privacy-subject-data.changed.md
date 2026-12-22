- `privacy`: `GET /subjects/{id}/export` is now `POST /subjects/{id}/export`, and `DELETE /subjects/{id}` is now
  `POST /subjects/{id}/erase`. Both take the person's email address or phone number (`value`), checked against the hash
  kept and passed to every module, or `skip_modules: true`; the export has `requests` and `modules`, is audited, and an
  AI agent's call waits for approval. A module that fails is named in `503 kernel.subject_data_failed`. MCP tools `privacy.export_subject` and `privacy.erase_subject` take the same fields.
- `privacy`: exporting the data of a request answers `409 privacy.subject_without_account` when its subject has no
  account, instead of an export that missed the data held about them; closing their `delete` request as `completed`
  records `remaining: null` (not checked).
- Event `privacy.subject_erased` carries `modules` (the modules that erased their part; `null`: left out) and no longer
  `birth_date_recorded` and `representative_recorded`.
- `autoxide_privacy::api`: `SubjectConsents`, `Subject`, `SubjectConsent`, `Guardian` and `CurrentNotice` moved to
  `autoxide_kernel::privacy`; `SubjectConsent::new` is now `grant` / `withdraw`, `by_guardian` is `guardian`, channels
  and relations are enums, `legal_basis` is `needs_consent`. `subject_id`, `request_token` and `record_birth_date` are on
  the trait `Subjects`. The constant `SUBJECT_ERASED` is gone: contribute `SubjectData`.
