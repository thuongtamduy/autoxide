- Event stream (`GET /api/v1/kernel/events/stream`): memory no longer grows with a burst of events. Each server
  reads new events in batches (at most 10000 per database per round, the rest right after), a reconnect's backfill
  is sent batch by batch (past 10000 events: what was read, then `event: reset`), and the IDs kept to skip
  duplicates have a fixed cap. A client that reads nothing for `AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS`
  (default 30) while events wait for it is cut off with `event: closed` (code `kernel.stream_slow_client`);
  it reconnects with `Last-Event-ID` and misses nothing.
- Event stream: an event declared `to_recipient` reaches its recipient only when the row's `recipient_user_id`
  and the payload's `recipient` name the same person; a row where they differ or the column is empty (written
  before the event was declared `to_recipient`, or not through `Outbox`) reaches no one, live or on reconnect.
