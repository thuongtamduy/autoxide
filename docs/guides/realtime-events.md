# Receiving events in real time

Vietnamese: [`realtime-events.vi.md`](realtime-events.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`), and the TypeScript SDK (`sdk/typescript`). They run as tests against every build, so they match the server of this version.

`GET /api/v1/kernel/events/stream` keeps a connection open and pushes events to you as they happen, as [Server-Sent Events](https://html.spec.whatwg.org/multipage/server-sent-events.html): an admin screen refreshes when a record changes, a work queue when a new item comes in. Only events a module **declares streamable** are sent, with the same permission as reading the record over REST — the stream never pushes raw table changes. Systems that must not miss anything while they are offline for longer than a week use webhooks instead.

The server must set `AUTOXIDE_EVENTS_STREAM=true`; otherwise the endpoint answers `404 kernel.stream_disabled`.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Which events stream

The module catalog lists each event with its `stream_permission`; events without it are not streamed. A module makes an event streamable when it declares it, with `EventInfo::new(…).streamable(<permission>)`. Events marked `stream_recipient` are meant for one person and need no permission (see [Who sees what](#who-sees-what)): the `notifications` module sends `notifications.inbox_received`, `notifications.inbox_updated` and `notifications.inbox_all_read` so an app shows a new notification or an unread count at once. Apart from these, the foundation modules shipped with the core declare no streamable event: the others you stream are those of your own modules (the examples below use `notes.note_created`, an event of the sample module `notes`).

<!-- example: streamable-events -->
```bash
curl -sS "$API/api/v1/kernel/modules/auth" -H "Authorization: Bearer $TOKEN"
```

## Open a stream

Name the events in `names`, comma-separated: `module.event`, or `module.*` for every streamable event of a module that you may see. This server does not enable streaming, so here it answers `404`; with `AUTOXIDE_EVENTS_STREAM=true` it answers `200` and keeps the connection open (`curl -N` prints each event as it comes).

<!-- example: open-stream -->
```bash
curl -sS "$API/api/v1/kernel/events/stream?names=notes.note_created,notes.*" \
  -H "Authorization: Bearer $TOKEN"
# expect: 404
```

Each event is one frame:

```text
id: 0193f1c2-5a7e-7c3d-8e21-4b6f0a9d2c11
event: notes.note_created
data: {"id":"0193f1c2-5a7e-7c3d-8e21-4b6f0a9d2c11","name":"notes.note_created","occurred_at":"2026-11-18T09:30:00Z","subject":"notes.note:0193…","actor_kind":"user","payload":{"after":{…}}}
```

A `: ping` comment comes every 15 seconds so proxies keep the connection open.

## Who sees what

- Only events of your tenant.
- For each event, the permission in `stream_permission`. Naming an event you may not see answers `403 permission_denied`; with `module.*` such events are left out.
- With a permission narrower than the whole tenant (a role at one organization unit), you receive only the events you caused yourself: the stream does not match your unit against the event's.
- Through an API key bound to an organization unit, you receive only events about a unit of that branch (events a module declares about a unit, `EventInfo::about_unit()`); events about the whole tenant or naming no unit are left out, whoever caused them. Your own `stream_recipient` events still reach the key.
- Events marked `stream_recipient` (a module declares them with `EventInfo::to_recipient()`) reach only the person they are for, in their own tenant, without any permission: you receive your own and never anyone else's, whatever permissions you or they hold. They carry ids and states, not content: on `notifications.inbox_received`, read the notification with `GET /api/v1/notifications/me/inbox`. They are not written to the audit log and never go to webhooks.

## Reconnect without losing events

Delivery is **at least once**. When the connection drops, reconnect with the `Last-Event-ID` header set to the last `id` you received — the browser's `EventSource` does this for you — or with `last_event_id=` in the query when you cannot set headers. You then receive what you missed, and possibly a few events again: skip ids you already have.

Events are kept 7 days. When your last id is older, or is not an event of the named ones you may see, the stream sends `event: reset` first: reload your data over REST, then keep listening. When you missed more than 10000 events (1000 when your client fell behind while connected), the stream sends what it read up to that point, then `event: reset`: reload the same way. A client that reads nothing for 30 seconds (`AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS`) while events wait for it (at most 256 per stream) is cut off: the server drops what was waiting, sends `event: closed` with `data: {"code":"kernel.stream_slow_client",…}` and ends the stream; reconnect with your last id and you miss nothing. Every 10 seconds (`AUTOXIDE_EVENTS_RECHECK_SECONDS`) the server checks your credentials and permissions again: when your token was revoked or your account locked, or you may receive none of the named events any more, it closes the stream without sending what was still waiting (reconnecting then answers 401 or 403); when your permissions narrowed, it stops sending what you may no longer see, including events already waiting for a slow client. When the server itself cannot check (database trouble), it keeps your last permissions through at most two failed checks in a row and closes the stream at the third. It also closes each stream after 30 minutes and when it shuts down; reconnect the same way. Several servers behind a load balancer are fine: every server reads events from the database, so you may reconnect to any of them.

## Limits

Each server keeps at most `AUTOXIDE_EVENTS_STREAM_MAX_PER_USER` streams per person (default 5) for their sign-in sessions together, and as many again for all their API keys together; `AUTOXIDE_EVENTS_STREAM_MAX_PER_TENANT` streams of staff per tenant (200) and `AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT` of end users (100), counted apart so end users never take the streams staff need; and `AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS` in all (1000), of which end users may take `AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT` (60 %). More answer `429 kernel.stream_too_many`. Open one stream per screen with every event name it needs, not one per event. Behind Nginx, the response already carries `X-Accel-Buffering: no`; other proxies must not buffer `text/event-stream`.

## With the SDK

`EventSource` cannot send an `Authorization` header, so read the stream with `fetch`:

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
