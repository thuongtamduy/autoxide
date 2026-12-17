- Module `privacy`: each purpose's notice states its legal basis (`legal_basis`: `consent`, or a case where Law
  91/2025/QH15 Article 19 needs no consent, with `basis_detail`); a purpose not resting on consent takes no consent and
  `has_consent` answers whether processing may go on. The list is `legal_bases` in `GET /api/v1/privacy/rules`, and
  impact dossiers are prefilled with each purpose's basis.
- Module `privacy`: refusing a `delete`, `withdraw_consent`, `restrict` or `object` request needs a `refusal_basis`.
- Module `privacy`: a filed impact assessment gets `update_due_at` when a purpose is declared (next six-month mark)
  or the data protection contact changes (10 days), with reminder event `privacy.dossier_deadline`.
- Module `privacy`: a breach records the report confirming it (`confirmation_reference`, `confirmed_at`), required
  before closing; closed breach records are deleted five years after closing (retention `privacy.breaches`).
- Module `privacy`: `Consents::has_consent_many` answers `has_consent` for many users with a few queries per thousand.
