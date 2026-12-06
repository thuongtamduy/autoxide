- Module `mail`: the event `mail.delivery_failed` carries the recipient's address, so a webhook endpoint or
  automation rule that receives it now needs `mail.bounces.read` too (like `auth.user_created` needs the
  permission to read personal data); before, `webhooks.manage` alone was enough. It is a tenant-wide event.
- Module `webhooks`: `POST /api/v1/webhooks/{id}/secret` (rotate the signing secret) needs a recent sign-in
  (`step_up_required`), like creating an endpoint: it stops the old secret at once and returns the new one.
