//! The foundation of Autoxide: what every module builds on (configuration, database, error type, HTTP,
//! module contract). The kernel knows no module - dependencies go in one direction, from module to kernel
//! (`cargo xtask check` verifies this).
//!
//! Layout: files are arranged in private groups - `contracts/` (traits modules provide to each
//! other), `data/` (database), `security/`, `ops/` (operations), `values/` (value types). On top are the
//! parts every module touches: `error`, `response`, `i18n`, `module`, `config`, `http`, `event`, `job`,
//! `mcp`. Public paths do NOT carry the group name: the `pub use` below keeps
//! `autoxide_kernel::unstable::ai::TextModel` for modules in separate repos, and `crate::ai::…` inside the
//! kernel - the group is private so there is no second path (`autoxide_kernel::contracts::ai`). A new
//! module goes into the group that fits it (each group file records which step 33+ modules belong there)
//! and is then added to `pub use`; the test `tests/public_paths.rs` guards every public path.

// `#[derive(Record)]` sinh mã gọi `::autoxide_kernel::…`; dòng này cho chính kernel dùng được derive đó.
extern crate self as autoxide_kernel;

// Hàm của kiểu ổn định mà chữ ký nhắc kiểu thử nghiệm (`unstable::…`): công khai khi bật feature `unstable`, còn lại
// chỉ mã trong kernel gọi được. Viết một lần thay vì chép hàm hai bản `#[cfg(…)]`; dùng được trong khối `impl`.
macro_rules! unstable_pub {
    ($(#[$meta:meta])* async fn $($item:tt)*) => {
        #[cfg(feature = "unstable")]
        $(#[$meta])* pub async fn $($item)*
        #[cfg(not(feature = "unstable"))]
        $(#[$meta])* pub(crate) async fn $($item)*
    };
    ($(#[$meta:meta])* fn $($item:tt)*) => {
        #[cfg(feature = "unstable")]
        $(#[$meta])* pub fn $($item)*
        #[cfg(not(feature = "unstable"))]
        $(#[$meta])* pub(crate) fn $($item)*
    };
}

mod contracts;
mod data;
mod ops;
mod security;
mod untrusted;
mod values;

pub use contracts::privacy;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use contracts::{
    accounts, ai, analytics, blocks, einvoice, identity, mail, moderation, payment, provider, push,
    report, resource, sms, storage, voice, zns,
};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use data::sync;
pub use data::{database, db, migration, pagination, tenancy, version};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use data::{numbering, reference, search};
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
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use ops::{automation, find, work};
pub(crate) use ops::{builtin, module_catalog, user_flags};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use ops::{doctor, task};
pub use ops::{setup, telemetry};
pub use security::{access, secret, tls};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use security::{antispam, entitlement, idempotency, ip_hash, net, throttle};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use values::{csv, email, public_url, template};
pub use values::{money, time};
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
}
