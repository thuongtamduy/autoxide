- Module `privacy`: closing a `withdraw_consent` request without a purpose as `completed` now withdraws every consent
  the person still holds, instead of withdrawing nothing.
- Module `privacy`: the `Location` of `POST /api/v1/privacy/subject-requests` names the status page the sender can
  read, and that of `POST /api/v1/privacy/purposes/{id}/notices` the notice version just published.
