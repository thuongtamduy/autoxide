- Kernel events: `Delivered::origin` carries the request that recorded an event (`RequestOrigin`: request id, client
  IP address and source port, resolved with the trusted proxy settings); events recorded outside a request (jobs,
  CLI commands, event handlers) have none. Every `<module>_events` table gets three nullable columns (`request_id`,
  `client_ip`, `client_port`) through the kernel helper upgrade `h0002_events_request_origin`, applied by
  `autoxide migrate` to modules of other repositories too.
- Kernel events: `EventInfo::hashed(&["after.email"])` names payload fields a long-term store (the audit log) keeps only
  as a hash; listed as `hashed` in `docs/events.json`.
- HTTP: `AUTOXIDE_HTTP_CLIENT_IP_HEADER=Forwarded` (RFC 7239) now works: the client address and source port come from the
  chosen element's `for=` value. A client-sent `x-request-id` longer than 64 characters (before: 128) is replaced by a
  new id, so logs and events carry the same id.
