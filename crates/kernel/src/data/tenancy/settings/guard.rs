//! Checks of a setting that need the tenant's own data ([`SettingGuard`]): a value that is well formed but wrong for
//! THIS tenant now, e.g. a default section that does not exist, or "sign in only through single sign-on" while no
//! account can still sign in another way. Kept out of `system.rs` by responsibility.

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use serde_json::Value;

use super::TenantSetting;
use crate::error::Error;
use crate::tenancy::{OrgId, TenantContext};

/// How long the guards of one save may take together: they run while the save holds the tenant's settings lock and a
/// write transaction (on SQLite, the only one of the database).
//
// Bản debug (test, `cargo run`) chậm hơn nhiều lần và chạy song song trên máy bận.
pub(super) const TIME_LIMIT: Duration =
    Duration::from_secs(if cfg!(debug_assertions) { 20 } else { 2 });

/// A check a module runs before one of its settings is saved, with the tenant's data at hand. Contribute it in `start`:
/// `context.contribute::<dyn SettingGuard>(Arc::new(…))?`
/// ([`StartContext::contribute`](crate::module::StartContext::contribute)).
///
/// Contract:
///
/// - It runs on every save and removal of the settings it names: per tenant (REST, the platform staff routes,
///   the MCP tools) and, for a setting inherited down the organization tree, on every unit. It runs after the value
///   passed the setting's own checker and the caller's permission checks, inside the write transaction that saves it,
///   after the tenant's settings lock: two saves of one tenant run one after the other.
/// - Return `Err` to refuse; nothing is stored, and the error reaches the caller unchanged, so use a code of the module
///   (`<module>.…`, with its translation): usually 422 [`Error::validation`] on field `value`, or 409 when the tenant's
///   data must change first.
/// - It only reads: through `transaction` (the module's own tables, latest committed data), other modules through their
///   traits with `tenant`. Reading through `tenant.db()`, use `read_latest()`: `read()` may lag behind.
/// - Keep it short: no network call, no password hashing, no write, no lock (a lock on units after the settings lock can
///   deadlock on Postgres). The guards of one save get 2 seconds together, then the save is refused with
///   `kernel.setting_check_timeout` (503) and nothing is stored.
/// - **What it cannot see:** a change of the data it read, made at the same moment or later (the section deleted right
///   after it was made the default). Check there too: refuse to delete what a setting names (read it with
///   [`TenantSettings::get_locked`](super::TenantSettings::get_locked), which waits for a save in progress), or ignore a
///   value that no longer fits when you read it.
/// - It may hold the module's service, whatever that service holds: the core drops the guards when the program stops, and
///   refuses every save from then on (503 `shutting_down`).
/// - Not run when a value is not typed by someone: a tenant's settings restored from a backup, and a unit moved under another parent (it inherits other values).
///
/// ```
/// use autoxide_kernel::db::TenantTx;
/// use autoxide_kernel::error::{Error, FieldError};
/// use autoxide_kernel::tenancy::{ProposedSetting, SettingGuard, TenantContext, TenantSetting};
///
/// const DEFAULT_SECTION: TenantSetting =
///     TenantSetting::new("news.default_section", "Section of articles that name none.");
///
/// # async fn section_exists(_: &TenantTx, _: &str) -> Result<bool, Error> { Ok(true) }
/// struct SectionExists;
///
/// #[autoxide_kernel::async_trait]
/// impl SettingGuard for SectionExists {
///     fn settings(&self) -> Vec<&'static str> {
///         vec![DEFAULT_SECTION.name()]
///     }
///
///     async fn check(
///         &self,
///         transaction: &TenantTx,
///         _tenant: &TenantContext,
///         proposed: &ProposedSetting<'_>,
///     ) -> Result<(), Error> {
///         match proposed.text() {
///             Some(slug) if !section_exists(transaction, slug).await? => Err(Error::validation(vec![
///                 FieldError::new("value", "news.section_unknown", "must be the slug of a section"),
///             ])),
///             _ => Ok(()),
///         }
///     }
/// }
/// ```
//
// `#[async_trait]`: hàm `async` gọi qua `dyn Trait`.
#[async_trait::async_trait]
pub trait SettingGuard: Send + Sync {
    /// The settings it checks: names of [`TenantSetting`]s or keys of settings per unit, declared by the same module
    /// (anything else is an error at start).
    fn settings(&self) -> Vec<&'static str>;

    /// `Ok` when `tenant` may store what is `proposed` now.
    async fn check(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        proposed: &ProposedSetting<'_>,
    ) -> Result<(), Error>;
}

/// The change a [`SettingGuard`] judges. Its `Debug` output hides the value (it may be a secret).
//
// Trường riêng tư: thêm thông tin về sau không phá module.
pub struct ProposedSetting<'a> {
    name: &'a str,
    value: Proposed<'a>,
    others: &'a HashMap<String, String>,
}

/// The value about to be stored; `None` inside: removed.
pub(super) enum Proposed<'a> {
    Tenant(Option<&'a str>),
    Unit(OrgId, Option<&'a Value>),
}

impl std::fmt::Debug for ProposedSetting<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProposedSetting").field("name", &self.name).finish_non_exhaustive()
    }
}

impl<'a> ProposedSetting<'a> {
    pub(super) fn new(
        name: &'a str,
        value: Proposed<'a>,
        others: &'a HashMap<String, String>,
    ) -> Self {
        ProposedSetting { name, value, others }
    }

    /// The setting being changed, one of [`SettingGuard::settings`].
    pub fn name(&self) -> &str {
        self.name
    }

    /// The text about to be stored: the value of a per-tenant setting, or of a setting per unit whose value is a JSON
    /// string. `None`: the setting is being removed (back to the server-wide or inherited value), or its value is not a
    /// text ([`json`](Self::json)).
    pub fn text(&self) -> Option<&str> {
        match self.value {
            Proposed::Tenant(value) => value,
            Proposed::Unit(_, value) => value.and_then(Value::as_str),
        }
    }

    /// The JSON value about to be stored for a setting per unit; `None` when it is being removed, and for a per-tenant
    /// setting ([`text`](Self::text)).
    pub fn json(&self) -> Option<&Value> {
        match self.value {
            Proposed::Tenant(_) => None,
            Proposed::Unit(_, value) => value,
        }
    }

    /// The setting is being removed.
    pub fn is_removal(&self) -> bool {
        matches!(self.value, Proposed::Tenant(None) | Proposed::Unit(_, None))
    }

    /// The unit the value is set on; `None` for a per-tenant setting.
    pub fn unit(&self) -> Option<OrgId> {
        match self.value {
            Proposed::Tenant(_) => None,
            Proposed::Unit(unit, _) => Some(unit),
        }
    }

    /// What the tenant has set for another per-tenant setting, as this save finds it (no cache); `None` when unset or
    /// secret.
    pub fn other(&self, setting: &TenantSetting) -> Option<&str> {
        // Theo khai báo hiện tại: dòng cũ của cài đặt nay khai bí mật có thể còn chữ trơn.
        let value = self.others.get(setting.name()).filter(|_| !setting.is_secret());
        value.map(String::as_str)
    }
}

/// Runs `checks`; a temporary error when they take longer than `limit`.
pub(super) async fn in_time(
    limit: Duration,
    checks: impl Future<Output = Result<(), Error>>,
) -> Result<(), Error> {
    tokio::time::timeout(limit, checks).await.unwrap_or_else(|_| {
        Err(Error::unavailable(
            "kernel.setting_check_timeout",
            "Checking the new value took too long, so nothing was changed. Try again in a moment.",
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hạn bằng 0 cho bộ kiểm không bao giờ xong: không chờ thật.
    #[tokio::test]
    async fn bo_kiem_treo_bi_cat() {
        let error = in_time(Duration::ZERO, std::future::pending()).await.unwrap_err();
        assert_eq!((error.code(), error.kind().status()), ("kernel.setting_check_timeout", 503));
        assert!(in_time(TIME_LIMIT, async { Ok(()) }).await.is_ok());
    }

    #[test]
    fn debug_khong_in_gia_tri() {
        let others = HashMap::new();
        let proposed = ProposedSetting::new("x.key", Proposed::Tenant(Some("s3cret")), &others);
        assert!(!format!("{proposed:?}").contains("s3cret"));
        assert_eq!(
            (proposed.text(), proposed.unit(), proposed.is_removal()),
            (Some("s3cret"), None, false)
        );
    }
}
