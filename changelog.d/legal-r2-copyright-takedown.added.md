- Module `compliance`: copyright notice and counter-notice for rights holders' reports (Decree 17/2023/ND-CP
  Article 114, rule `cases.deadlines` version 3; rights of kind `copyright` or `related_right` only): cases carry
  `restrict_due_at` (72 hours), `objection_due_at` (10 working days after the temporary removal, mailed to the
  owners of the target and the reporter) and `objected_at`; the reported party objects with
  `POST /api/v1/compliance/cases/{id}/objections` (the target is shown again and the objection mailed to the
  reporter); staff cannot decide `upheld` while an objection is still possible (`compliance.objection_pending`)
  or hide the target again after one (`compliance.objection_made`); with no objection the case is decided
  `upheld` by the hourly schedule.
