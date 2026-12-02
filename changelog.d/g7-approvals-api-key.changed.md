- `POST /api/v1/kernel/approvals/{id}/approve` and `…/reject` refuse an API key, an OAuth client or an agent with
  `403 kernel.approval_session_required` before looking up the request, so the answer no longer depends on which
  ids exist (it was `404 kernel.approval_not_found` for an unknown id, `403 kernel.approval_forbidden` otherwise).
  `kernel.approval_forbidden` remains for a person without the command's permissions.
