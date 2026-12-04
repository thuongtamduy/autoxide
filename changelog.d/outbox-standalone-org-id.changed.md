- Kernel: `Outbox::standalone(module, events)` takes the events the module declares, and like the outbox of a
  running program refuses an event declared `EventInfo::about_unit` whose payload states no `org_id` - a module's
  own tests now catch the mistake too.
