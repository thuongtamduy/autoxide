- Module `privacy`: once a person is erased, the name of the parent or guardian and the evidence kept with each consent
  given stay 3 years as proof, then are removed (retention `privacy.consent_proof`); those of a withdrawal are removed at once.
  Before, they stayed until the tenant was deleted. People erased before the upgrade get 3 years from the upgrade.
- Module `privacy`: a person's data export now holds the contact address they left, the parent or guardian's name, the
  reasons a request was extended, refused or lifted, and the evidence of their consents; what describes someone else is
  named in `left_out`. `GET /me/consents/history` no longer shows the evidence of an answer a guardian gave,
  and nothing a person reads about themselves names a member of staff any more (`assignee_id`, `lifted_by`, `recorded_by` are
  `null`).
- Module `audit`: an entry whose event no running module declares (a module turned off) no longer shows its before, after and
  details.
- AI agents must now send `If-Match` (MCP: `version`) on the `privacy` commands that wait for a person's approval and
  change an existing record (complete, file or discard a dossier; close or lift a request; confirm its contact address; publish a
  notice): the approval is for one version of the record.
