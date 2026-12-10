- Real-time inbox: module `notifications` sends `notifications.inbox_received`, `notifications.inbox_updated` and
  `notifications.inbox_all_read` through the event stream (`GET /api/v1/kernel/events/stream?names=notifications.*`)
  to the person whose inbox changed, and to nobody else, with no permission needed; reconnecting with
  `Last-Event-ID` sends what was missed in the last 7 days. The payload holds ids and states only, not the text.
- Kernel: `EventInfo::to_recipient()` declares an event meant for one person (the payload's `recipient`): the
  stream sends it to that person alone, and subscribers of every event (the audit log, webhooks) never receive it.
  The module catalog marks such events `stream_recipient`, `docs/events.json` marks them `recipient`.
