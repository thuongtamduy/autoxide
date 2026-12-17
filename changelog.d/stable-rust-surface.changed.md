- Rust API for modules: every public item of `autoxide-kernel` and `autoxide-testkit` is now either stable (listed in
  `docs/COMPATIBILITY.md`) or behind a feature. Newly stable: retention (`privacy::RetentionPolicy`, `DataCategory`,
  `Keep`), masking (`privacy::mask_*`, `MASK`, `SensitiveReads`, `version::Masked`), `pagination::{PageRequest,
  Pagination, Order, MAX_LIMIT, page_of, text_key_cursor}`, `response::{Accepted, AcceptedAt}`, `secret::{Sealer,
  is_sealed}`, `time::{TimeOfDay, Precision, TimeUnit, ParseError}`, `graphql::Relation`, `database::Database`, and in
  the test kit the MCP client (`mcp::McpClient` and its types), `FakeTenantSettings`, the leak and schema checks and
  the OpenAPI snapshot.
- Moved paths: `autoxide_kernel::tls` → `unstable::tls`; `telemetry::propagate` → `unstable::telemetry::propagate`;
  `privacy::{PersonalDataExport, RetentionCatalog}` → `unstable::privacy`; `response::WithStatus` and
  `response::problem_type` → `unstable::response`; `graphql::GraphqlSetup` → `unstable::graphql`;
  `database::is_transient` → `unstable::db::is_transient`. `Database` methods other than `backend()`, and
  `DatabaseError`, are internal (feature `host`).
- Test kit: `FakeMailer`, `FakeProviderServer` (`ProviderRequest`, `Reply`), `FakeDns`, `MemoryStorage`,
  `MemoryIdempotencyStore`, the S3 settings, `thread_subscriber`, `check_text_snapshot`, `http::Client`,
  `McpClient::new` / `legacy` and the template-database helpers now need the test kit feature `unstable`.
