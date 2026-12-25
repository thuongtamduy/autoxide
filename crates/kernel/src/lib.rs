//! The foundation of Autoxide: what every module builds on (configuration, database, error type, HTTP,
//! module contract). The kernel knows no module - dependencies go in one direction, from module to kernel
//! (`cargo xtask check` verifies this).
//!
//! Layout: files are arranged in private groups - `contracts/` (traits modules provide to each
//! other), `data/` (database), `security/`, `ops/` (operations), `values/` (value types). On top are the
//! parts every module touches: `error`, `response`, `i18n`, `module`, `config`, `http`, `event`, `job`,
//! `mcp`. Public paths do NOT carry the group name: the `pub use` below keeps
//! `autoxide_kernel::mail::Mailer` for modules in separate repos, and `crate::mail::…` inside the
//! kernel - the group is private so there is no second path (`autoxide_kernel::contracts::mail`). A new
//! module goes into the group that fits it (each group file records which modules belong there)
//! and is then added to `pub use`; the test `tests/public_paths.rs` guards every public path.
//!
//! # The `unstable` module
//!
//! `autoxide_kernel::unstable` holds the experimental tier: shared services and helpers that are not settled yet
//! (see the contract tiers in `docs/COMPATIBILITY.md`). It exists only behind the Cargo feature `unstable`, which is
//! off by default, so a module that depends on it shows that reliance in its own `Cargo.toml`. Nothing in it is
//! promised to stay the same: it may change or disappear in any minor release, and each change is listed in the
//! changelog. This reference is generated with default features, so the module is not rendered here; read its
//! source on GitHub or build the docs with `--features unstable`. Everything outside `unstable` is the stable tier.

// `#[derive(Record)]` sinh mã gọi `::autoxide_kernel::…`; dòng này cho chính kernel dùng được derive đó.
extern crate self as autoxide_kernel;

mod contracts;
mod data;
mod ops;
mod security;
mod untrusted;
mod values;

#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use contracts::{accounts, provider, push, resource, sms, storage};
pub use contracts::{mail, privacy};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use data::sync;
pub use data::{database, db, migration, pagination, search, tenancy, version};
// Hạng thử nghiệm: `unstable::version`.
pub(crate) use data::precondition;
// Hạng nội bộ: chính kernel chạy `backup` (backup theo lịch) và `transfer` (dời / tách / xuất khách) nên code ở đây,
// nhưng chỉ binary dùng — bên ngoài đi qua `autoxide_kernel::host::…` khi bật feature `host` (chỉ `autoxide-host`
// bật). Tắt feature thì phần chỉ binary gọi thành "không ai gọi": `allow` là vì thế, không phải mã chết.
pub(crate) use data::{backup, transfer};
// Khoá dòng trên câu SeaORM: chỉ kernel dùng (module dùng `for_update`, `Tx::lock_key` của `db`).
pub(crate) use data::rows;
// `telemetry`: nối trace W3C. `propagate` ở hạng thử nghiệm (`unstable::telemetry`), `trust_caller_trace` ở hạng nội
// bộ (`host::telemetry`); trong kernel vẫn viết `crate::telemetry::…`.
pub(crate) use ops::telemetry;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use ops::work;
pub(crate) use ops::{builtin, module_catalog, user_flags};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use ops::{doctor, task};
pub use ops::{figures, find};
pub use security::{access, antispam, secret, throttle};
// `tls`: cài provider của rustls trước khi dựng HTTP client — hạng thử nghiệm (`unstable::tls`).
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use security::tls;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use security::{entitlement, idempotency, ip_hash, net};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use values::email;
pub use values::{currency, public_url, time};
// Hạng thử nghiệm: các mô-đun trên ở `pub(crate) use` chỉ cho mã bên trong kernel
// (`crate::blocks::…`); bên ngoài đi qua `autoxide_kernel::unstable::…` khi bật feature `unstable`. Tắt feature thì
// phần mà chỉ module dùng thành "không ai gọi" — `allow` ở trên và ở chỗ khai mô-đun là vì thế, không phải mã chết.

pub mod config;
pub mod error;
pub mod event;
/// Bulk export to CSV files, the counterpart of [`imports`]: a module declares an [`Exporter`](exports::Exporter) in
/// [`Manifest::exporters`](crate::module::Manifest::exporters) (its columns, the filters it takes and the permission it needs) and registers an
/// [`ExportHandler`](exports::ExportHandler) with
/// [`StartContext::export_handler`](crate::module::StartContext::export_handler) (read one page of rows as the person
/// exporting). The job, the permission checks, the file, its download and its deletion are the kernel's
/// (`/api/v1/kernel/exports`). Column types are [`imports::ColumnKind`].
pub mod exports {
    pub use crate::ops::exports::{
        ExportColumn, ExportContext, ExportFilter, ExportFilters, ExportHandler, ExportRow,
        ExportValue, Exporter, FilterKind,
    };
}
pub mod graphql;
#[cfg(feature = "host")]
pub mod host;
pub mod http;
pub mod i18n;
/// Bulk import of CSV / Excel files: a module declares an [`Importer`](imports::Importer) in
/// [`Manifest::importers`](crate::module::Manifest::importers) (its columns and the permission it needs) and registers an
/// [`ImportHandler`](imports::ImportHandler) with
/// [`StartContext::import_handler`](crate::module::StartContext::import_handler) (check one row, write a batch in the
/// kernel's transaction). Files, runs, progress and errors are the kernel's (`/api/v1/kernel/imports`).
pub mod imports {
    pub use crate::ops::imports::{
        ColumnKind, ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
    };
}
pub mod job;
pub mod mcp;
pub mod module;
pub mod program;
pub mod response;
pub mod stream;
/// Templates written by tenants: the variables a kind of template may use. The engine itself is
/// `unstable::template`.
pub mod template {
    pub use crate::values::template_variable::Variable;

    #[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
    pub(crate) use crate::values::template::{TemplateEngine, read_setting};
}
#[cfg(feature = "unstable")]
pub mod unstable;

/// Lets a trait have `async fn` and still be used as `dyn Trait` (`#[async_trait]` on the trait and on each impl).
/// Modules write `autoxide_kernel::async_trait` instead of depending on the `async-trait` crate.
pub use async_trait::async_trait;

/// Paths used by the code the kernel's macros generate. Not part of the contract: never write them by hand
/// (`cargo xtask check` refuses `__private` in module code).
#[doc(hidden)]
pub mod __private {
    pub use autoxide_macros::SerdeAttributes;
    pub use axum;
    pub use utoipa;
    pub use uuid::Uuid;
    /// The checks `#[derive(Validate)]` generates calls to.
    pub mod check {
        pub use crate::http::check::*;
    }

    /// Written only by `#[derive(Record)]`: a hand-written `impl Record` cannot exist.
    pub trait RecordSeal {}

    /// Written only by `#[derive(Record)]` with `soft_delete`: a hand-written `impl SoftDelete` cannot exist.
    pub trait SoftDeleteSeal {}
}
