- Public enums and structs of `autoxide-kernel`, `autoxide-testkit` and the `api` of every module are now
  `#[non_exhaustive]`, so adding a variant or a field after 1.0 no longer breaks code that depends on them
  (new `cargo xtask check` rules `exhaustive` and `deprecated-note`; types closed by nature, such as `Order`,
  `Realm`, `Scope` or the response envelopes `Data` and `Page`, are listed with a reason in
  `xtask/exhaustive-allow.txt`). If your module is built against these crates:
  - build a struct with its constructor instead of a struct literal or `..Default::default()`
    (`NewTenant::new(slug, name)`, `StepUp::new(at, window)`, `Bounds::new(floor, ceiling)`,
    `TenantEntitlements::unrestricted().with_feature("…")`, `NewAccount::new(email, name).with_admin(true)`,
    `OutboundCall::new(…).with_recording(…)`, `ConsentEvidence::new(text, version, source)`, and the like);
    a struct that is only read, never built, needs no change;
  - add a wildcard arm `_ => …` to a `match` over such an enum (`Verdict`, `Part`, `StorageLocation`,
    `EInvoiceFormat`, `MetricValue`, `Recipient`, `Requester`, `SearchOp`, `VerificationSession`, …) and choose the
    safe default for a variant added later (hold for review, hand over to a person, skip).
- `RelocateTable::copy` and `clean` are deprecated with a note that names `copy_into` / `clean_from`.
