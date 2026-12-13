- Module `notifications`: `PUT /api/v1/notifications/me/preferences` returns how many choices were saved
  (`{"data": {"saved": n}}`) instead of an unpaged list; read the choices with `GET /me/preferences`.
