- Public enums and structs of `autoxide-kernel`, `autoxide-testkit` and the `api` of every module are now
  `#[non_exhaustive]` unless they decide something by their variants, so adding a variant or a field after 1.0 no
  longer breaks code that depends on them (new `cargo xtask check` rules `exhaustive` and `deprecated-note`).
  Enums whose variants decide who may do what, spam, ownership, the kind of caller, the flow of money, tax or the state
  of a document or payment (`Verdict`, `Requester`, `ActorKind`, `OrderStatus`, `FundsFlow`, `Relation`, …) stay
  exhaustive on purpose: a new variant must break the code that decides, never fall into `_`. They are listed with a
  reason in `xtask/exhaustive-allow.txt`, together with types closed by nature (`Order`, `Realm`, `Scope`, the response
  envelopes `Data` and `Page`). If your module is built against these crates:
  - build a struct with its constructor and setters instead of a struct literal or `..Default::default()`
    (`NewTenant::new(slug, name).placement(…)`, `TenantChanges::new().status("suspended")`,
    `StepUp::new(at, window)`, `Bounds::new(floor, ceiling)`, `NewAccount::new(email, name).admin(true)`,
    `OutboundCall::new(…).record(true)`, `ConsentEvidence::new(text, version, source)`, and the like; a setter has the
    name of the field it sets); a struct that is only read, never built, needs no change;
  - add a wildcard arm `_ => …` to a `match` over a `#[non_exhaustive]` enum (`Part`, `StorageLocation`,
    `EInvoiceFormat`, `MetricValue`, `Recipient`, `SearchOp`, …) and choose the safe default for a variant added
    later (skip with a `warn` log, hand over to a person, refuse).
- `RelocateTable::copy` and `clean` are deprecated with a note that names `copy_into` / `clean_from`.
- `StepUp::window` is now the kernel's `time::Duration` (was `jiff::SignedDuration`), and `StepUp::new` takes
  `impl Into<Duration>`, so a `SignedDuration` still works as the argument; read the field with `Duration::as_secs`.
