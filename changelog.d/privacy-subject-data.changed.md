- `privacy`: `GET /subjects/{id}/export` is now `POST /subjects/{id}/export`, and `DELETE /subjects/{id}` is now
  `POST /subjects/{id}/erase`. Both take the person's email address or phone number (`value`), checked against the hash
  kept and passed to every module, or `skip_modules: true`; the export has `modules`, is audited, and an AI agent's call
  waits for approval. MCP tools `privacy.export_subject` and `privacy.erase_subject` take the same fields.
- `privacy`: exporting the data of a request, or closing a `delete` request as `completed`, answers
  `409 privacy.subject_without_account` when its subject has no account, instead of an export and evidence that missed
  the data held about them.
- `autoxide_privacy::api`: `SubjectConsents`, `Subject`, `SubjectConsent`, `Guardian` and `CurrentNotice` moved to
  `autoxide_kernel::privacy`; `SubjectConsent::new` is now `grant` / `withdraw`, `by_guardian` is `guardian`, channels
  and relations are enums, `legal_basis` is `needs_consent`. `subject_id`, `request_token` and `record_birth_date` are on
  the trait `Subjects`. The constant `SUBJECT_ERASED` is gone: contribute `SubjectData`.
