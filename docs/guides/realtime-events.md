# Receiving events in real time

Read when: a screen must update as things happen (`GET /api/v1/kernel/events/stream`, [Server-Sent Events](https://html.spec.whatwg.org/multipage/server-sent-events.html)).

- Off unless the server sets `AUTOXIDE_EVENTS_STREAM=true`; otherwise `404 kernel.stream_disabled`.
- Only events a module declares streamable, never raw table changes. A system that may be offline longer than the retention (7 days) uses [webhooks](webhooks.md).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

## Which events

The module catalog lists each event's `stream_permission` (none: not streamed) or `stream_recipient`. Module side: `EventInfo::new(…).streamable(<permission>)`, `EventInfo::to_recipient()`. Of the foundation modules only `notifications` streams: `notifications.inbox_received`, `notifications.inbox_updated`, `notifications.inbox_all_read` (recipient events). Examples use `notes.note_created` of the sample module `notes`.

<!-- example: streamable-events -->
```bash
curl -sS "$API/api/v1/kernel/modules/auth" -H "Authorization: Bearer $TOKEN"
```

## Open a stream

`names`: comma-separated `module.event` or `module.*`. One stream per screen with every name it needs. `404` here (streaming off); on a server with it on, `200` and the connection stays open (`curl -N`).

<!-- example: open-stream -->
```bash
curl -sS "$API/api/v1/kernel/events/stream?names=notes.note_created,notes.*" \
  -H "Authorization: Bearer $TOKEN"
# expect: 404
```

```text
id: 0193f1c2-5a7e-7c3d-8e21-4b6f0a9d2c11
event: notes.note_created
data: {"id":"0193f1c2-…","name":"notes.note_created","occurred_at":"2026-11-18T09:30:00Z","subject":"notes.note:0193…","actor_kind":"user","payload":{"after":{…}}}
```

A `: ping` comment every 15 s keeps proxies open. Nginx: the answer carries `X-Accel-Buffering: no`; other proxies must not buffer `text/event-stream`.

## Who sees what

- Only your tenant's events, each needing its `stream_permission`. Naming an event you may not see → `403 permission_denied`; `module.*` silently leaves it out.
- A permission narrower than the tenant (role at one unit): only events you caused yourself.
- API key bound to a unit: only events about a unit of that branch (`EventInfo::about_unit()`); tenant-wide events are left out.
- `stream_recipient` events reach only the person they are for, without permission, never anyone else. They carry ids and states, not content (read the inbox over REST), and never go to the audit log or webhooks.

## Reconnect without losing events

Delivery is **at least once**: reconnect with `Last-Event-ID` (or `last_event_id=` in the query) = the last `id`; skip ids you already have. Any server behind a load balancer will do.

| The stream sends | Why | Do |
| --- | --- | --- |
| `event: reset` first | last id older than 7 days, or not one of the named events you may see | reload over REST, keep listening |
| events, then `event: reset` | more than 10000 missed (1000 when you fell behind while connected) | same |
| `event: closed`, `kernel.stream_slow_client` | read nothing for `AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS` while events waited (max 256 waiting) | reconnect with last id; nothing lost |
| closes | token revoked, account locked, no named event visible any more (rechecked every `AUTOXIDE_EVENTS_RECHECK_SECONDS`; reconnect then answers 401/403), third failed check in a row, after 30 min, shutdown | reconnect with last id |

Narrowed permissions stop the events you may no longer see, also those already waiting.

## Limits

Beyond these → `429 kernel.stream_too_many`:

- per person, per server: `AUTOXIDE_EVENTS_STREAM_MAX_PER_USER` for sign-in sessions, as many again for all their API keys;
- per tenant: `AUTOXIDE_EVENTS_STREAM_MAX_PER_TENANT` (staff) and `AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT` (end users), counted apart;
- per server: `AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS`, of which end users take at most `AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT`.

## Reading with `fetch`

`EventSource` cannot send `Authorization`:

```ts
const baseUrl = "https://api.example.com";
const token = "axk1_…"; // read it from your secret store
let lastId: string | undefined; // keep it across reconnects
const seen = new Set<string>(); // ids already handled
declare function handle(event: unknown): void; // your code

// Call it again when it returns: it resumes after lastId.
export async function listen(): Promise<void> {
  const response = await fetch(`${baseUrl}/api/v1/kernel/events/stream?names=notes.note_created`, {
    headers: { Authorization: `Bearer ${token}`, ...(lastId ? { "Last-Event-ID": lastId } : {}) },
  });
  const reader = response.body!.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break; // closed by the server: reconnect with lastId
    buffer += value;
    let end;
    while ((end = buffer.indexOf("\n\n")) >= 0) {
      const frame = buffer.slice(0, end);
      buffer = buffer.slice(end + 2);
      const id = frame.match(/^id: (.*)$/m)?.[1];
      const data = frame.match(/^data: (.*)$/m)?.[1];
      if (frame.includes("event: reset")) { /* reload over REST */ }
      if (id && data && !seen.has(id)) { seen.add(id); lastId = id; handle(JSON.parse(data)); }
    }
  }
}
```
