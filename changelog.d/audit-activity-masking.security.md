- Module `audit`: the sentences of `GET /api/v1/audit/activity` no longer show personal data (emails,
  phone numbers) to a caller who lacks the module's personal-data permission; they are masked by the
  same rule as the audit log itself.
