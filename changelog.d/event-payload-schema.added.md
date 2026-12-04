- Event payloads have a contract: `docs/events.json` gives each event's `payload` JSON Schema (`data.payload` of a
  webhook), and `cargo xtask api-diff` compares it between releases (a removed or retyped field, a field made
  optional or a new required field is a break; a new optional field is not). Every event of the kernel and of core
  and official modules has one; experimental modules may still publish untyped events.
- Modules declare an event from its payload type with `EventInfo::of::<Payload>(description)` (name from
  `Event::NAME`, schema from `Schema`); `Outbox::record` refuses another payload type for that event. A record's
  change is the shared `autoxide_kernel::event::Change<T>` (`before` / `after`). `cargo xtask check` adds the rule
  `event-payload`.
