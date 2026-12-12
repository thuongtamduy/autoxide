- An approval request for an AI agent's command now carries `details`: the fields of the command's body and query,
  read from exactly the bytes the agent must send again, secrets masked, never cut (a command too large to show is
  refused with 422). Only the credential that asked and the people who may decide it see `details`. An endpoint lists the body
  fields to show with `approval_shows = [...]` on `#[endpoint]` (OpenAPI `x-approval-shows`); without it every field is
  shown. `POST /api/v1/notifications/messages/email` shows the kind, recipient, `cc`, `bcc`, attachments, link and
  parameters. Details are cleared 30 days after the request expired (job `kernel.clean_approvals`) and when the account
  of the person who asked is deleted, and are part of that person's data export (`approval_requests`).
