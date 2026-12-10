- Event stream (`GET /api/v1/kernel/events/stream`): an API key bound to an organization unit receives
  only events about a unit of its branch (events declared `about_unit`), plus its owner's own
  `stream_recipient` events. Resuming with a `Last-Event-ID` that is not an event you may see now
  sends `event: reset` instead of replaying.
- Event stream limits: end users and staff are counted apart (new
  `AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT`, default 100, and
  `AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT`, default 60 % of `AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS`);
  `AUTOXIDE_EVENTS_STREAM_MAX_PER_TENANT` now counts staff streams only, and a person's API keys together have
  their own `AUTOXIDE_EVENTS_STREAM_MAX_PER_USER` share apart from their sign-in sessions.
- Module event tables (`<module>_events`) have a `recipient_user_id` column, indexed with `tenant_id`,
  filled by the outbox for `to_recipient` events.
