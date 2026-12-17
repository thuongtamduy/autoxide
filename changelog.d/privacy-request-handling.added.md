- Module `privacy`: the staff list of data subject requests (`GET /api/v1/privacy/requests`, MCP `list_requests`)
  filters by `kind`, `assignee_id` and `due_before` (open requests overdue or soon due) and sorts by deadline
  (`sort=due`).
- Module `privacy`: event `privacy.request_outcome` tells a sending module that a data subject must be told their
  request was extended or closed; the status page of a request link (`POST /api/v1/privacy/subject-requests/status`)
  shows the extension reason and the outcome written for the person.
- Module `privacy`: a user gives their own birth date once at `PUT /api/v1/privacy/me/birth-date`; another module
  records one with `SubjectConsents::record_birth_date`.
- Module `privacy`: `GET /api/v1/privacy/purposes/{id}/notices/{version}` reads one notice version.
