//! Service của `promotions`: MỌI logic nằm ở đây và ở các file con. Handler REST và tool MCP chỉ
//! lấy dữ liệu vào, kiểm permission, gọi service — nên hai đường cho cùng một kết quả (luật kiến
//! trúc 8).
//!
//! Hàm chạm database của khách đi qua handle `tenant.db()` (bước 33: handle tự lọc theo khách); dữ liệu luật dùng
//! chung đọc ở database điều khiển (`ControlPlane`).

use autoxide_kernel::access::{OrgTarget, Permission, Principal, Scope};
use autoxide_kernel::db::{
    Bounds, Cond, Executor, Queries as _, Record, Tenant, TenantKey, TenantTx,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::{TimeUnit, TimeZone, Timestamp};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use uuid::Uuid;

use std::sync::Arc;

use autoxide_catalog::api::Catalog;
use autoxide_kernel::i18n::Translations;
use autoxide_kernel::unstable::entitlement::EntitlementsHandle;
use autoxide_organizations::api::OrgDirectory;

use crate::compiled::CompiledCache;
use crate::config::PromotionsConfig;
use crate::legal::LegalCache;

/// Mọi việc của module. Không giữ database của khách: database đi theo `TenantContext` của từng
/// lời gọi; `databases` chỉ để đọc dữ liệu luật ở database điều khiển.
pub(crate) struct PromotionsService {
    pub(crate) databases: DatabaseRegistry,
    /// Bảng mặt điều khiển của module (dữ liệu luật dùng chung mọi khách).
    pub(crate) control: autoxide_kernel::db::ControlPlane,
    pub(crate) outbox: Outbox,
    pub(crate) entitlements: EntitlementsHandle,
    /// `dyn Catalog` của `catalog` (đăng ký trước): biến thể, giá tham chiếu, sàn giá.
    pub(crate) catalog: Arc<dyn Catalog>,
    /// `dyn OrgDirectory` của `organizations` khi đã cài: cài đặt kế thừa, múi giờ cửa hàng.
    pub(crate) orgs: Option<Arc<dyn OrgDirectory>>,
    pub(crate) translations: Translations,
    pub(crate) config: PromotionsConfig,
    pub(crate) legal_cache: LegalCache,
    pub(crate) compiled: CompiledCache,
    pub(crate) jobs: autoxide_kernel::job::JobQueue,
    /// Sổ đồng ý của `compliance` khi đã cài: bằng chứng đồng ý cho lời nhắc flash sale.
    pub(crate) consents: Option<Arc<dyn autoxide_compliance::api::ConsentLedger>>,
    /// `dyn Notifier` của `notifications` khi đã cài: gửi lời nhắc; không có thì không gửi.
    pub(crate) notifier: Option<Arc<dyn autoxide_notifications::api::Notifier>>,
}

impl PromotionsService {
    /// Giá trị hiệu lực của cài đặt `key` ở nút `org`; không có `organizations` thì `None`.
    pub(crate) async fn setting(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        key: &str,
    ) -> Result<Option<serde_json::Value>, Error> {
        let Some(orgs) = &self.orgs else {
            return Ok(None);
        };
        Ok(orgs.setting(tenant, org, key).await?.and_then(|found| found.value))
    }

    /// Múi giờ của nút `org` (`organizations.timezone`, kế thừa); chưa đặt thì giờ Việt Nam.
    pub(crate) async fn timezone(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<TimeZone, Error> {
        Ok(self
            .setting(tenant, org, "organizations.timezone")
            .await?
            .and_then(|value| value.as_str().and_then(TimeZone::get))
            .or_else(|| TimeZone::get("Asia/Ho_Chi_Minh"))
            .unwrap_or(TimeZone::UTC))
    }
}

/// Bây giờ, cắt tới micro giây: Postgres lưu tới micro giây, SQLite lưu nguyên. Cắt trước để hai
/// database trả về cùng một giá trị và so bằng nhau được.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Cắt một thời điểm client gửi tới micro giây (như [`now`]).
pub(crate) fn micros(at: Timestamp) -> Timestamp {
    at.truncate_to(TimeUnit::Microsecond)
}

/// Nút của chương trình mới khi người tạo không nêu: gốc nếu họ có `permission` cho cả khách; nút
/// duy nhất nếu mọi grant ở một nút; nhiều nút thì phải chọn (`promotions.org_required`).
pub(crate) fn default_org(
    tenant: &TenantContext,
    principal: &Principal,
    permission: &Permission,
) -> Result<OrgId, Error> {
    let grants = principal.grants(permission);
    if grants.is_empty() || grants.iter().any(|grant| grant.scope == Scope::Tenant) {
        return Ok(root_of(tenant.id()));
    }
    let first = grants[0].org;
    if grants.iter().all(|grant| grant.org == first) {
        return Ok(first);
    }
    Err(Error::new(
        ErrorKind::Validation,
        "promotions.org_required",
        "You work in several organization units: give `org_id`.",
    )
    .with_field(FieldError::new(
        "org_id",
        "required",
        "you work in several organization units: choose one",
    )))
}

/// Đích kiểm quyền của bản ghi thuộc nút `org`.
pub(crate) fn at(org: Uuid) -> OrgTarget {
    OrgTarget::new(OrgId::from_uuid(org), None)
}

/// Đọc bản ghi thuộc nút `org`: cần `permission` phủ nút; không phủ thì báo như không có.
pub(crate) async fn readable<C: Executor>(
    principal: &Principal,
    connection: &C,
    permission: &Permission,
    org: Uuid,
    not_found: impl FnOnce() -> Error,
) -> Result<(), Error> {
    match principal.require_at(connection, permission, at(org)).await {
        Err(error) if error.code() == "org_out_of_scope" => Err(not_found()),
        other => other,
    }
}

/// Ghi bản ghi thuộc nút `org` trong transaction: không đọc được thì 404 (không lộ bản ghi tồn
/// tại), đọc được mà không ghi được thì 403; nút đang khoá → `org_frozen`.
pub(crate) async fn writable<C: Executor>(
    principal: &Principal,
    transaction: &C,
    write: &Permission,
    org: Uuid,
    not_found: impl FnOnce() -> Error,
) -> Result<(), Error> {
    let target = at(org);
    if principal.require_at(transaction, &crate::permissions::READ, target).await.is_err()
        && principal.require_at(transaction, write, target).await.is_err()
    {
        return Err(not_found());
    }
    principal.require_write_at(transaction, write, target).await
}

/// Tăng số phiên bản bộ chương trình của khách, cùng transaction với thay đổi: máy chủ nào cũng
/// biết phải nạp lại `CompiledPromotions`.
/// Khoá dòng phiên bản bộ luật đã biên dịch của khách tới hết `transaction` ghi (tạo dòng nếu chưa
/// có). Dùng làm khoá chung của khách khi phải xét nhiều chương trình cùng lúc (vd tổng số ngày
/// giảm giá trong năm khi bật): hai lần bật nối đuôi nhau, bên sau thấy bên trước đã bật.
/// Khoá SAU dòng chương trình (cùng thứ tự với [`bump_revision`] ở cuối mọi lệnh ghi) để không
/// deadlock.
pub(crate) async fn lock_revision(
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<(), Error> {
    use crate::entity::revision;
    ensure_revision(transaction, tenant).await?;
    // `for_update`: SQLite bỏ qua (transaction ghi đã giữ khoá cả database), Postgres khoá dòng.
    transaction.find::<revision::Model>().for_update().one().await?;
    Ok(())
}

pub(crate) async fn bump_revision(
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<(), Error> {
    use crate::entity::revision;
    ensure_revision(transaction, tenant).await?;
    transaction
        .update::<revision::Model>()
        .adjust(revision::Model::REVISION, 1, Bounds::ANY)
        .exec()
        .await?;
    Ok(())
}

/// Dòng phiên bản của khách (mỗi khách một dòng, khoá `tenant_id`): tạo nếu chưa có.
async fn ensure_revision(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    use crate::entity::revision;
    transaction
        .insert(revision::Model { tenant_id: TenantKey::new(tenant.id()), revision: 0 })
        .on_conflict_do_nothing([revision::Model::TENANT_ID.key()])
        .exec()
        .await?;
    Ok(())
}

/// Đọc qua một transaction ghi ngắn thay vì kết nối đọc (trước đây: kết nối ghi): thấy ngay dòng một request khác
/// vừa commit, kể cả khi kết nối đọc là read replica còn trễ. Dùng cho kiểm "đã có chưa" của lệnh ghi gọi lại được.
pub(crate) async fn read_fresh<R: Record<Scope = Tenant>>(
    tenant: &TenantContext,
    filter: Cond<R>,
) -> Result<Vec<R>, Error> {
    let transaction = tenant.db().begin_write().await?;
    let rows = transaction.find::<R>().filter(filter).all().await?;
    transaction.rollback().await?;
    Ok(rows)
}
