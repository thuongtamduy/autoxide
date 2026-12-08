//! Service của module `automations`: MỌI logic nằm ở đây; handler REST và tool MCP chỉ lấy dữ liệu
//! vào, gọi service, trả kết quả.
//!
//! - `rules`: tạo / sửa / xoá / bật / tắt luật; `validate`: kiểm luật một lần lúc lưu.
//!
//! Service không giữ database: database là của khách, đi theo `TenantContext` của từng lời gọi;
//! việc không có request (job theo lịch) mở ngữ cảnh khách qua `TenantDirectory`, với lý do khai ở `cross_tenant`.

pub(crate) mod catalog;
pub(crate) mod rules;
pub(crate) mod runs;
pub(crate) mod validate;

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::automation::AutomationDirectory;
use autoxide_kernel::unstable::event::EventCatalog;
use autoxide_kernel::unstable::template::TemplateEngine;
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use uuid::Uuid;

use crate::config::AutomationsConfig;

/// Thứ service cần, lấy lúc `Module::start`.
pub(crate) struct Automations {
    /// Cửa sang khách khác (chỉ với lý do khai trong manifest): job kiểm lịch mở khách của luật tới hạn.
    pub tenants: TenantDirectory,
    pub outbox: Outbox,
    pub jobs: JobQueue,
    /// Tool và mẫu luật của mọi module (điền sau khi mọi module khởi động).
    pub directory: AutomationDirectory,
    /// Mọi event đã khai (kiểm kích hoạt).
    pub events: EventCatalog,
    pub templates: TemplateEngine,
    /// Quyền HIỆN TẠI của người tạo luật (module xác thực công bố). Không có thì hành động không
    /// chạy được (`automations.owner_unavailable`).
    pub authenticator: Option<Arc<dyn Authenticator>>,
    /// Múi giờ của nút (`organizations.timezone`).
    pub orgs: Option<Arc<dyn autoxide_organizations::api::OrgDirectory>>,
    /// Nơi lưu idempotency key chung với REST (module `idempotency`): bước gọi tool không chạy hai
    /// lần.
    pub idempotency: Option<Arc<dyn autoxide_kernel::unstable::idempotency::IdempotencyStore>>,
    /// Gửi thông báo (bước `notify`, luật tự tạm dừng).
    pub notifier: Option<Arc<dyn autoxide_notifications::api::Notifier>>,
    /// Số liệu dùng được làm kích hoạt `metric`.
    pub metrics: crate::metrics::MetricSources,
    /// Mọi permission đã khai (permission không theo nút thì giới hạn chỉ theo tên).
    pub permissions: autoxide_kernel::unstable::access::PermissionCatalog,
    pub config: AutomationsConfig,
}

impl Automations {
    /// Quyền luật `rule` chạy với: quyền HIỆN TẠI của `run_as`, giới hạn bởi quyền của API key đã
    /// tạo / sửa / bật luật nếu có — chỉ permission key có, trong
    /// hàng rào nút của key, cùng loại bên làm và ID key (audit thấy key). `None`: không còn người
    /// dùng đó (hay không có module xác thực).
    pub(crate) async fn rule_principal(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        rule: &crate::entity::rule::Model,
    ) -> Result<Option<autoxide_kernel::access::Principal>, Error> {
        let Some(authenticator) = &self.authenticator else { return Ok(None) };
        if self.credential_revoked_for(tenant, rule).await? {
            return Ok(None);
        }
        let Some(owner) = authenticator.acting_principal_of(tenant, rule.run_as).await? else {
            return Ok(None);
        };
        bounded(tenant, owner, rule, &self.permissions).await.map(Some)
    }

    /// API key / grant OAuth đã lưu, sửa hay bật luật (`run_as_api_key`) đã bị thu hồi (hết hạn thì không tính).
    /// Kiểm mỗi lần dựng quyền của luật, không chỉ trông vào event thu hồi (có thể chưa tới, hay vào dead letter).
    pub(crate) async fn credential_revoked_for(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        rule: &crate::entity::rule::Model,
    ) -> Result<bool, Error> {
        match (&self.authenticator, rule.run_as_api_key) {
            (Some(authenticator), Some(credential)) => {
                Ok(!authenticator.credential_active(tenant, credential).await?)
            }
            _ => Ok(false),
        }
    }
}

/// `owner` giới hạn bởi bản chụp quyền lúc lưu / bật luật trong `rule` (không có thì giữ nguyên): theo tên
/// permission VÀ phạm vi (nút, độ sâu) — quyền được nới sau đó, kể cả nới phạm vi, không tới luật.
pub(crate) async fn bounded(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    owner: autoxide_kernel::access::Principal,
    rule: &crate::entity::rule::Model,
    catalog: &autoxide_kernel::unstable::access::PermissionCatalog,
) -> Result<autoxide_kernel::access::Principal, Error> {
    let Some(raw) = &rule.run_as_limit else { return Ok(owner) };
    let limit: autoxide_kernel::access::PrincipalSnapshot =
        serde_json::from_str(raw).map_err(Error::internal)?;
    let limit = limit.restore();
    let mut bounded = owner.bounded_by(tenant, &limit, catalog).await?;
    if let Some(fence) = limit.fence() {
        bounded = bounded.with_fence(fence);
    }
    // Loại credential của người lưu luật nằm trong bản chụp: client OAuth thì luật chạy dưới danh nghĩa grant đó (loại
    // `agent`, audit thấy grant; `run_as_api_key` giữ ID grant để tạm dừng khi grant bị thu hồi), API key thì gắn key.
    if let Some(oauth) = limit.oauth() {
        bounded = bounded.with_oauth(autoxide_kernel::unstable::access::OAuthAccess::new(
            oauth.grant_id(),
            oauth.client_id().to_owned(),
            String::new(),
        ));
    } else if let Some(key) = rule.run_as_api_key {
        bounded = bounded.via_api_key(key);
    }
    Ok(bounded.with_actor_kind(limit.actor_kind()))
}

/// Cột `run_as_api_key`, `run_as_limit` cho người đang lưu / bật luật: luôn chụp quyền của người làm lúc
/// này (`run_as_limit`), nên luật không bao giờ có hơn quyền lúc tạo / sửa / bật — kể cả khi tài khoản sau đó
/// được thêm quyền; credential uỷ quyền (API key hay grant OAuth) thì kèm ID
/// của nó.
pub(crate) fn credential(
    principal: &autoxide_kernel::access::Principal,
) -> Result<(Option<Uuid>, Option<String>), Error> {
    let limit = serde_json::to_string(&principal.snapshot()).map_err(Error::internal)?;
    Ok((principal.credential_id(), Some(limit)))
}

/// Bây giờ, cắt tới micro giây (hai database lưu cùng một giá trị — dùng làm phiên bản).
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

pub(crate) fn rule_not_found(id: Uuid) -> Error {
    Error::not_found("automations.rule_not_found", "There is no automation rule `{id}`.")
        .with_param("id", id)
}

pub(crate) fn run_not_found(id: Uuid) -> Error {
    Error::not_found("automations.run_not_found", "There is no automation run `{id}`.")
        .with_param("id", id)
}

/// Lệnh chỉ người làm được (không phải AI agent): bật luật agent tạo, duyệt bước rủi ro.
pub(crate) fn human_required() -> Error {
    Error::forbidden(
        "automations.human_required",
        "A person must do this, not an AI agent: sign in, or use an API key of kind `human`.",
    )
}
