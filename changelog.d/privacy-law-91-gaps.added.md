- Module `privacy`: a request to restrict (`restrict`) or object to (`object`) processing now takes effect when it is
  recorded: `Consents::has_consent` answers `false` and the new `Consents::is_restricted` answers `true` for its purpose
  (no purpose: every purpose) until the request is rejected or the person consents to that purpose again; completing
  the request keeps it in force; a type implementing `Consents` must implement `is_restricted` (no default). Event
  `privacy.processing_restricted` (`autoxide_privacy::api::restriction` reads it); `effective` in the consent lists
  follows the same rule. **After upgrading**, `restrict` / `object` requests that were
  already completed take effect too: they block their purpose until the person consents to it again.
- Module `privacy`: a request to delete closes with proof, in its `privacy.request_updated` event and the subject's data
  export: the account deletion event that closed it, or — when staff close it as `completed` — who confirmed it and
  which modules still held data in the person's export then.
- Module `audit`: the personal data export (`GET /api/v1/auth/me/export`) includes the person's audit entries — what
  they did (without before / after values) and the changes to their own account.
- Module `audit`: every export of the audit log is recorded as event `audit.log_exported` (who, filters, format, number
  of entries), and so lands in the audit log itself; MCP tool `list_activity`, the same answer as
  `GET /api/v1/audit/activity`.
- Module `mail`: the personal data export includes the person's current address, its bounce / suppression record and
  the log of mail sent to it (masked recipient, template, status — never subject or body).
- Module `privacy`: rejecting a `restrict` / `object` request, or its cancellation when the account is deleted, records
  event `privacy.processing_resumed` (`autoxide_privacy::api::PROCESSING_RESUMED`; `restriction` reads it too).
