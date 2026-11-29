- Kernel, for module authors: `db::Update::adjust` works on `i32` columns too (counters of attempts, strikes),
  bounded by the column type, so adding past `i32::MAX` changes no row on both databases;
  `response::Accepted<T>` answers `202 Accepted` with `{"data": …}`; `UpgradeContext::all_tenants(reason)` gives a
  data upgrade `db` handles over every tenant of the database it upgrades. Test kit: `Reply` queues an answer of
  `FakeProviderServer` with extra headers and a delay (`server.reply_with(…)`).
