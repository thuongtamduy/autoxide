- Module `privacy`: data subjects without an account can make requests (see, correct, delete…) through a link mailed
  to them: `GET /api/v1/privacy/subjects/{id}/request-token` (or `SubjectConsents::request_token`) gives a signed
  token valid 30 days, and the public `POST /api/v1/privacy/subject-requests` records the request with the same legal
  deadlines and reminders. Staff record requests received in person or on paper for them with `POST /requests`.
  A child's request names the parent or guardian making it (`guardian`), except to withdraw consent, restrict or
  object. Erasing a subject closes their open requests.
