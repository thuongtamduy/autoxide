//! What global search (`find`) and the overview figures (`figures`) share: the registry of sources modules contribute,
//! the choice of units, and asking them under one time limit. The decision which sources a caller may ask ([`Gate`]) is
//! also the work inbox's (`work`).

use std::future::Future;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use futures_util::StreamExt as _;
use uuid::Uuid;

use crate::access::{OrgTarget, Permission, Principal};
use crate::entitlement::{EntitlementsHandle, TenantEntitlements};
use crate::error::{Error, FieldError};
use crate::tenancy::{OrgId, TenantContext, UnitScope, root_of};

/// At most this many sources are asked at the same time for one request (each holds a read connection).
const PARALLEL_SOURCES: usize = 2;

/// One contributed source: its module, its id (`<module>.<name>`), the source.
pub(crate) struct Entry<S: ?Sized> {
    pub module: &'static str,
    pub id: &'static str,
    pub source: Arc<S>,
}

// Viết tay thay vì `derive`: `derive(Clone)` đòi `S: Clone`, mà `S` ở đây là `dyn Trait`; clone `Arc` không cần.
impl<S: ?Sized> Clone for Entry<S> {
    fn clone(&self) -> Self {
        Entry { module: self.module, id: self.id, source: self.source.clone() }
    }
}

/// The registry of one kind of source, in the order modules start. Cheap to clone: all clones see the same registry.
pub(crate) struct Sources<S: ?Sized> {
    // Ghi chỉ lúc khởi động; đọc mỗi request. Không giữ khoá qua `await`.
    entries: Arc<RwLock<Vec<Entry<S>>>>,
}

impl<S: ?Sized> Clone for Sources<S> {
    fn clone(&self) -> Self {
        Sources { entries: self.entries.clone() }
    }
}

impl<S: ?Sized> Default for Sources<S> {
    fn default() -> Self {
        Sources { entries: Arc::default() }
    }
}

impl<S: ?Sized> Sources<S> {
    /// Registers `source` of `module` under `id`, which must be `<module>.<name>` and not used yet; `what` names the
    /// kind of source in the startup error.
    pub(crate) fn add(
        &self,
        what: &str,
        module: &'static str,
        id: &'static str,
        source: Arc<S>,
    ) -> Result<(), Error> {
        let name = id.strip_prefix(module).and_then(|rest| rest.strip_prefix('.'));
        if name.is_none_or(str::is_empty) {
            return Err(Error::internal(format!(
                "{what} `{id}` of module `{module}` must be named `{module}.<name>`"
            )));
        }
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if entries.iter().any(|entry| entry.id == id) {
            return Err(Error::internal(format!("{what} `{id}` is registered twice")));
        }
        entries.push(Entry { module, id, source });
        Ok(())
    }

    pub(crate) fn all(&self) -> Vec<Entry<S>> {
        self.entries.read().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// Reads the `org_id` and `scope` parameters; what is wrong is added to `problems`.
pub(crate) fn units(
    org_id: Option<Uuid>,
    scope: Option<&str>,
    problems: &mut Vec<FieldError>,
) -> UnitScope {
    let unit = org_id.map(OrgId::from_uuid);
    match (scope, unit) {
        (None, None) => UnitScope::Accessible,
        (None | Some("subtree"), Some(unit)) => UnitScope::Subtree(unit),
        (Some("unit"), Some(unit)) => UnitScope::Unit(unit),
        (Some("unit" | "subtree"), None) => {
            problems.push(FieldError::new("org_id", "required", "is required"));
            UnitScope::Accessible
        }
        _ => {
            problems.push(FieldError::new("scope", "invalid", "must be `unit` or `subtree`"));
            UnitScope::Accessible
        }
    }
}

/// How a permission that is not a `ScopedPermission` opens data that belongs to no unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TenantWide {
    /// Held through any membership, as such a permission counts everywhere else.
    HeldAnywhere,
    /// Held at the tenant's root unit: for totals of the whole tenant, which someone who works at one branch must not
    /// learn.
    HeldAtRoot,
}

/// Decides which sources one caller may ask in one request.
///
/// The tenant's plan is read once, and only when a module depends on it; each permission is decided once, since
/// sources often share one.
pub(crate) struct Gate<'a> {
    entitlements: &'a EntitlementsHandle,
    tenant: &'a TenantContext,
    principal: &'a Principal,
    units: UnitScope,
    tenant_wide: TenantWide,
    plan: Option<Arc<TenantEntitlements>>,
    decided: Vec<(Permission, bool)>,
}

impl<'a> Gate<'a> {
    pub(crate) fn new(
        entitlements: &'a EntitlementsHandle,
        tenant: &'a TenantContext,
        principal: &'a Principal,
        units: UnitScope,
        tenant_wide: TenantWide,
    ) -> Self {
        Gate {
            entitlements,
            tenant,
            principal,
            units,
            tenant_wide,
            plan: None,
            decided: Vec::new(),
        }
    }

    /// Whether the tenant's plan turns `module` on.
    pub(crate) async fn includes(&mut self, module: &str) -> Result<bool, Error> {
        if self.entitlements.catalog().is_always_enabled(module) {
            return Ok(true);
        }
        let plan = match &self.plan {
            Some(plan) => plan,
            None => self.plan.insert(self.entitlements.snapshot(self.tenant.id()).await?),
        };
        Ok(plan.has_module(module))
    }

    /// Whether the tenant's plan turns `module` on and the caller holds `permission` in the units asked about.
    pub(crate) async fn admits(
        &mut self,
        module: &str,
        permission: Permission,
    ) -> Result<bool, Error> {
        if !self.includes(module).await? {
            return Ok(false);
        }
        if let Some((_, permitted)) = self.decided.iter().find(|(known, _)| *known == permission) {
            return Ok(*permitted);
        }
        let permitted = match self.permits(&permission).await {
            Ok(()) => true,
            // Lỗi hạ tầng (mất database…) không phải "không có quyền": im lặng bỏ nguồn thì người dùng tưởng không có gì.
            Err(error) if error.kind().status() >= 500 => return Err(error),
            Err(_) => false,
        };
        self.decided.push((permission, permitted));
        Ok(permitted)
    }

    async fn permits(&self, permission: &Permission) -> Result<(), Error> {
        let unit = match self.units {
            // Quyền theo đơn vị, không nêu đơn vị: giữ ở đâu đó là đủ để hỏi; nguồn lọc dòng theo đúng phạm vi. Đòi quyền
            // ở nút gốc thì người chỉ làm ở một nhánh không bao giờ tìm được gì.
            UnitScope::Accessible if permission.is_scoped() => {
                return self.principal.require(permission);
            }
            UnitScope::Accessible => root_of(self.tenant.id()),
            UnitScope::Unit(unit) | UnitScope::Subtree(unit) => unit,
        };
        if !permission.is_scoped() && self.tenant_wide == TenantWide::HeldAtRoot {
            self.principal.require_at_root(permission)?;
        }
        let read = crate::db::Raw::of(self.tenant.database().read());
        self.principal.require_at(&read, permission, OrgTarget::unowned(unit)).await
    }
}

/// Asks the sources, [`PARALLEL_SOURCES`] at a time, and returns their answers in the order given; `None` for one that
/// failed or did not answer in time. `timeout` counts for the whole request; when sources have to wait for their turn,
/// each gets at most half of it.
//
// Tối đa hai nguồn cùng lúc: mỗi nguồn giữ một kết nối đọc, nên hỏi mọi nguồn song song làm vài chục request cùng lúc
// rút cạn pool đọc (Postgres mặc định 10) và mọi request khác (cả `auth/me`) phải xếp hàng chờ kết nối. Một hạn chung cho
// cả request: nguồn phải chờ lượt không được thêm thời gian. Khi có nguồn phải chờ thì mỗi nguồn chỉ được nửa hạn: hai
// nguồn treo giữ cả hai chỗ tới hết hạn thì mọi nguồn sau không bao giờ tới lượt. Nhận `Vec` future dựng sẵn thay vì closure: stream giữ
// closure thì trình biên dịch không chứng minh được future của handler `Send` cho mọi lifetime ("FnOnce is not general
// enough").
pub(crate) async fn ask<T, F>(
    what: &'static str,
    timeout: Duration,
    asks: Vec<(&'static str, F)>,
) -> Vec<(&'static str, Option<T>)>
where
    F: Future<Output = Result<T, Error>>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    let each = if asks.len() > PARALLEL_SOURCES { timeout / 2 } else { timeout };
    let asks: Vec<_> = asks
        .into_iter()
        .enumerate()
        .map(|(place, (id, ask))| async move {
            // Tính lúc future bắt đầu chạy (tới lượt), không phải lúc dựng.
            let until = deadline.min(tokio::time::Instant::now() + each);
            let answer = match tokio::time::timeout_at(until, ask).await {
                Ok(Ok(answer)) => Some(answer),
                Ok(Err(error)) => {
                    tracing::warn!(kind = what, source = id, error = %error, "module source failed");
                    None
                }
                Err(_) => {
                    tracing::warn!(kind = what, source = id, "module source timed out");
                    None
                }
            };
            (place, id, answer)
        })
        .collect();
    // Không dùng `buffered`: nó giữ chỗ cho cả câu trả lời đã xong nhưng còn chờ nguồn đứng trước, nên một nguồn treo ở đầu
    // làm chỗ thứ hai nằm không. Lấy theo thứ tự xong rồi sắp lại.
    let mut answers: Vec<_> =
        futures_util::stream::iter(asks).buffer_unordered(PARALLEL_SOURCES).collect().await;
    answers.sort_unstable_by_key(|(place, _, _)| *place);
    answers.into_iter().map(|(_, id, answer)| (id, answer)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_org_id_va_scope() {
        let id = Uuid::from_u128(7);
        let unit = OrgId::from_uuid(id);
        let read = |org, scope| {
            let mut problems = Vec::new();
            let units = units(org, scope, &mut problems);
            (units, problems.into_iter().map(|p| p.field.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(read(None, None), (UnitScope::Accessible, vec![]));
        assert_eq!(read(Some(id), None), (UnitScope::Subtree(unit), vec![]));
        assert_eq!(read(Some(id), Some("subtree")), (UnitScope::Subtree(unit), vec![]));
        assert_eq!(read(Some(id), Some("unit")), (UnitScope::Unit(unit), vec![]));
        assert_eq!(read(None, Some("unit")).1, ["org_id"]);
        assert_eq!(read(Some(id), Some("all")).1, ["scope"]);
    }

    // Hạn rộng so với nguồn nhanh (trả lời ngay), nên máy bận không làm đỏ; các trường hợp chạy cùng lúc.
    #[tokio::test]
    async fn nguon_treo_xen_ke_khong_chan_nguon_sau() {
        let ask_all = async |hung: &[&str]| {
            let asks = ["a", "b", "c", "d", "e"]
                .into_iter()
                .map(|id| {
                    let hangs = hung.contains(&id);
                    (id, async move {
                        if hangs {
                            std::future::pending::<()>().await;
                        }
                        Ok::<_, Error>(id)
                    })
                })
                .collect();
            ask("test", Duration::from_secs(4), asks).await
        };
        let cases = [["a", "b"], ["a", "c"], ["b", "d"], ["d", "e"]];
        let answers = futures_util::future::join_all(cases.iter().map(|hung| ask_all(hung))).await;
        for (hung, answer) in cases.iter().zip(answers) {
            // Đúng thứ tự hỏi, và chỉ nguồn treo là không có câu trả lời.
            let expected =
                ["a", "b", "c", "d", "e"].map(|id| (id, (!hung.contains(&id)).then_some(id)));
            assert_eq!(answer, expected, "treo: {hung:?}");
        }
    }

    #[test]
    fn ma_nguon_phai_mang_ten_module_va_khong_trung() {
        let sources = Sources::<str>::default();
        let add = |id| sources.add("figure", "shop", id, Arc::from("x"));
        assert!(add("shop.orders").is_ok());
        assert!(add("shop.orders").is_err(), "trùng");
        assert!(add("shopping.orders").is_err());
        assert!(add("shop.").is_err());
        assert_eq!(sources.all().len(), 1);
    }
}
