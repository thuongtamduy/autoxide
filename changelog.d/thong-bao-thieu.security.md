- Module `notifications`: kinds the server sends by itself (job finished, emergency sign-in, password changed,
  support access request, privacy deadlines, digest, platform security notice) can no longer be sent by hand through
  `POST /api/v1/notifications/messages` or the MCP tool (422, error `automatic`), so a holder of `notifications.send`
  cannot fake a system security email.
