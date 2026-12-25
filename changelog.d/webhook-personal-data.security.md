- Module `webhooks`: the payload of a delivery whose event carries personal data, and the receiver's answer, are shown only to
  people who hold the event's `personal_permission` at its unit, as in the audit log (REST, MCP, GraphQL). Others get `null` and
  `withheld` with the reason; status, times, HTTP status and event name stay. A delivery kept back in a sandbox's message
  box holds only its id when its event carries personal data.
- Module `webhooks`: a delivery resent by hand, or after its endpoint changed, is not sent when no running module declares its
  event any more.
