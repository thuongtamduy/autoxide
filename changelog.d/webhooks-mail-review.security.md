- Module `mail`: the event `mail.delivery_failed` carries the recipient's address, so a webhook endpoint or
  automation rule that receives it now needs `mail.bounces.read` too (like `auth.user_created` needs the
  permission to read personal data); before, `webhooks.manage` alone was enough. It is a tenant-wide event.
