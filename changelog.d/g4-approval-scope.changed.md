- Agent approvals: a person deciding an agent's approval request must hold one of the command's permissions at least
  as widely as the agent did when it asked; otherwise `403` with code `kernel.approval_out_of_scope`. An AI agent
  calling `POST /api/v1/catalog/price-lists/{id}/changes/{change_id}/approve`,
  `POST /api/v1/promotions/promotions/{id}/participations/{participation_id}/approve` or
  `POST /api/v1/orders/review-summaries/{id}/approve` now gets `202 approval_required` and waits for a person.
