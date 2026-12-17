//! The foundation of Autoxide: what every module builds on (configuration, database, error type, HTTP,
//! module contract). The kernel knows no module - dependencies go in one direction, from module to kernel
//! (`cargo xtask check` verifies this).
//!
//! Layout: files are arranged in private groups - `contracts/` (traits modules provide to each
//! other), `data/` (database), `security/`, `ops/` (operations), `values/` (value types). On top are the
//! parts every module touches: `error`, `response`, `i18n`, `module`, `config`, `http`, `event`, `job`,
//! `mcp`. Public paths do NOT carry the group name: the `pub use` below keeps
//! `autoxide_kernel::unstable::mail::Mailer` for modules in separate repos, and `crate::mail::…` inside the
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

pub use contracts::privacy;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use contracts::{accounts, mail, provider, push, resource, sms, storage};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use data::search;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use data::sync;
pub use data::{database, db, migration, pagination, tenancy, version};
// Hạng nội bộ: chính kernel chạy `backup` (backup theo lịch) và `transfer` (dời / tách / xuất khách) nên code ở đây,
// nhưng chỉ binary dùng — bên ngoài đi qua `autoxide_kernel::host::…` khi bật feature `host` (chỉ `autoxide-host`
// bật). Tắt feature thì phần chỉ binary gọi thành "không ai gọi": `allow` là vì thế, không phải mã chết.
pub(crate) use data::{backup, transfer};
// Khoá dòng và cộng trừ có điều kiện trên câu SeaORM: chỉ kernel dùng (module dùng `Update::adjust`, `for_update`,
// `Tx::lock_key` của `db`). Test của kernel (crate ngoài) gọi được khi bật feature `testing`.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub use data::rows;
#[cfg(not(feature = "testing"))]
pub(crate) use data::rows;
// `telemetry`: nối trace W3C. `propagate` ở hạng thử nghiệm (`unstable::telemetry`), `trust_caller_trace` ở hạng nội
// bộ (`host::telemetry`); trong kernel vẫn viết `crate::telemetry::…`.
pub(crate) use ops::telemetry;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use ops::work;
pub(crate) use ops::{builtin, module_catalog, user_flags};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use ops::{doctor, task};
pub use security::{access, secret};
// `tls`: cài provider của rustls trước khi dựng HTTP client — hạng thử nghiệm (`unstable::tls`).
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use security::tls;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use security::{antispam, entitlement, idempotency, ip_hash, net, throttle};
pub use values::{currency, time};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use values::{email, public_url, template};
// Hạng thử nghiệm: các mô-đun trên ở `pub(crate) use` chỉ cho mã bên trong kernel
// (`crate::blocks::…`); bên ngoài đi qua `autoxide_kernel::unstable::…` khi bật feature `unstable`. Tắt feature thì
// phần mà chỉ module dùng thành "không ai gọi" — `allow` ở trên và ở chỗ khai mô-đun là vì thế, không phải mã chết.

pub mod config;
pub mod error;
pub mod event;
pub mod graphql;
#[cfg(feature = "host")]
pub mod host;
pub mod http;
pub mod i18n;
pub mod job;
pub mod mcp;
pub mod module;
pub mod response;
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
