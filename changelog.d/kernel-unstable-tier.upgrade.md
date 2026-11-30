- Rust API (modules built outside this repository): the experimental part of the kernel moved behind the Cargo
  feature `unstable` (off by default) and the path `autoxide_kernel::unstable::…` (D-20261126-contract-tiers). A
  module that uses it adds `features = ["unstable"]` to its `autoxide-kernel` dependency and changes the paths:
  `autoxide_kernel::<name>` → `autoxide_kernel::unstable::<name>` for `einvoice`, `zns`, `voice`, `sms`, `push`,
  `payment`, `blocks`, `analytics`, `report`, `automation`, `custom_fields`, `sync`, `moderation`, `store`, `find`,
  `suggest`, `summary`, `work`, `usages`, `texts`, `reasons`, `tags`, `bulk`, `list_exports`, `connections` and
  `resolve`; `autoxide_kernel::tenancy::{sandbox, distribution}` → `autoxide_kernel::unstable::tenancy::{sandbox,
  distribution}`; and the custom-domain, sandbox, tenant-move, site and link-token items of `autoxide_kernel::tenancy`
  (`TenantDomains`, `DnsTxtLookup`, `normalize_domain`, `Sandbox`, `TenantSandboxes`, `TenantMoves`,
  `Site`, `SiteQuery`, `OptionalTenant`, `link_token`, `resolve_link_token`, `check_return_url`…) →
  `autoxide_kernel::unstable::tenancy`; `TenantKind` and `TenantTableRows` stay in `autoxide_kernel::tenancy`. The
  phone number value type has a stable path, `autoxide_kernel::phone::PhoneNumber` (was `autoxide_kernel::sms::PhoneNumber`).
  `Manifest::unstable`, `Manifest::reason_lists`, `Manifest::overridable_texts`, `Modules::blocks`, `Modules::use_dns`
  and `Modules::sync_resources` need the feature too.
  Declare the feature yourself even when your module is built together with `autoxide` (whose binary turns
  `unstable` on, so Cargo's feature unification makes the build pass anyway): built on its own, or with another
  binary, a module that relies on unification stops compiling.
  The testkit fakes of these contracts (`FakeSmsSender`, `FakePaymentGateway`, `FakeEInvoiceProvider`,
  `FakeVoiceProvider`, the push and store fakes) and `TestApp::blocks` need the testkit feature `unstable`.
- Rust API: `autoxide_kernel::bench_seed` moved to `autoxide_testkit::bench_seed`; a module's benchmark seed command
  adds `autoxide-testkit` as an optional dependency of its `bench-seed` feature.
- Rust API: `cargo semver-checks` now checks the default features only, so changes behind `unstable` are not reported
  as breaking.
