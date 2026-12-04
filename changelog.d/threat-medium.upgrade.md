- A production server (`AUTOXIDE_HTTP_PUBLIC_URL` starting with `https://`) without `AUTOXIDE_SECRET_KEY` no longer
  starts: set it before upgrading (`openssl rand -base64 48`, the same on every server, a copy kept apart from the
  backups). Setting it for the first time needs no other step: the key the server kept in the database still opens
  what it encrypted. `AUTOXIDE_EVENTS_WS_RECHECK_SECONDS` is now `AUTOXIDE_EVENTS_RECHECK_SECONDS`.
- Webhook endpoints that existed before this release become endpoints of the whole tenant (`org_id` `null`, every
  branch's events). Review them after upgrading (`GET /api/v1/webhooks`): delete or recreate for one unit those that
  a person managing a single branch created.
