//! Quản trị duyệt API key (như GitHub cho chủ tổ chức duyệt token chi tiết): khách bật
//! cấu hình `auth.api_keys.require_approval` thì key mới ở trạng thái `pending` — chưa dùng được —
//! tới khi người có `auth.api_keys.approve` duyệt. Người giữ quyền duyệt tạo key trong phiên vừa xác nhận lại thì key
//! chạy ngay; key xoay vòng giữ trạng thái của key nó thay (cấu hình y hệt). Từ chối là thu hồi key.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, parsed_setting};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::KeyRow;
use super::service::{ApiKey, ApiKeyService, api_key_not_found, permissions_of, to_api_key};
use crate::events;

/// Giá trị cột `status`.
pub(crate) const ACTIVE: &str = "active";
pub(crate) const PENDING: &str = "pending";

/// Cấu hình theo khách: key mới cần quản trị duyệt.
pub(crate) const REQUIRE_APPROVAL: TenantSetting = TenantSetting::new(
    "auth.api_keys.require_approval",
    "`true`: a new API key waits for approval by someone with `auth.api_keys.approve` before it \
     works (keys made by those people work at once when they confirmed it is them in the last few \
     minutes, as for approving). `false` (default): keys work at once.",
)
.checked(check_flag)
// Tắt bước duyệt là mở cửa cho mọi key mới: phiên cũ bị lấy cắp không được tắt nó (đòi step-up như bản thân việc duyệt).
.needs_step_up();

fn check_flag(raw: &str) -> Result<(), FieldError> {
    parse_flag(raw).map(|_| ())
}

fn parse_flag(raw: &str) -> Result<bool, FieldError> {
    match raw.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(FieldError::new("value", "invalid", "must be `true` or `false`")),
    }
}

impl ApiKeyService {
    /// Trạng thái ban đầu của key do `creator` tạo ở khách `tenant`.
    pub(super) async fn initial_status(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
    ) -> Result<&'static str, Error> {
        let Some(settings) = &self.settings else { return Ok(ACTIVE) };
        let required =
            parsed_setting(settings.as_ref(), tenant, &REQUIRE_APPROVAL, parse_flag).await?;
        if required != Some(true) {
            return Ok(ACTIVE);
        }
        // Người giữ quyền duyệt tạo key là tự duyệt nó: cần đúng điều kiện như duyệt (phiên vừa xác nhận lại, đủ mạnh
        // theo `auth.step_up` — mật khẩu nhập lúc tạo key không thay được yếu tố thứ hai khi khách đòi `multi_factor`).
        // Chưa đủ thì key chờ duyệt như key của người khác, không chặn việc tạo.
        let approver = creator.has(&crate::permissions::API_KEYS_APPROVE)
            && creator.require_fresh(&crate::permissions::API_KEYS_APPROVE).is_ok();
        Ok(if approver { ACTIVE } else { PENDING })
    }

    /// Duyệt key `id` đang chờ. Cần `auth.api_keys.approve`, một phiên đăng nhập (API key không
    /// duyệt được key: key lộ không tự mở đường cho key khác) và phiên vừa xác nhận lại danh tính
    /// (step-up): duyệt là trao quyền vào cho một chương trình, nên phiên bị lấy cắp không được tự
    /// mở cửa. `risk = sensitive_data` không tự đòi step-up (việc xem dữ liệu nhạy cảm không bị
    /// hỏi), nên chỗ trao quyền này đòi rõ ràng.
    pub(crate) async fn approve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
    ) -> Result<ApiKey, Error> {
        caller.require(&crate::permissions::API_KEYS_APPROVE)?;
        if !caller.is_session() {
            return Err(Error::forbidden(
                "auth.api_key_cannot_approve_keys",
                "An API key cannot approve API keys. Sign in to approve keys.",
            ));
        }
        caller.require_fresh(&crate::permissions::API_KEYS_APPROVE)?;
        let now = Timestamp::now();
        let db = tenant.db();
        let transaction = db.begin_write().await?;
        // Duyệt là trao quyền bền (như tạo key, duyệt client OAuth): dưới khoá dòng người duyệt, tài khoản còn hoạt động
        // và phiên còn sống — đặt lại mật khẩu, khoá tài khoản, đăng xuất chen giữa lúc xác thực và lúc ghi thì không
        // duyệt. Nhân sự nền tảng vào khách khác (`operator_from`) mang phiên ở khách nhà, không có ở database này.
        if caller.operator_from().is_none()
            && caller.session_id().is_some()
            && (!crate::session::lock_grant(&transaction, caller.user_id(), None).await?
                || !crate::session::session_live_in(&transaction, caller).await?)
        {
            transaction.rollback().await?;
            return Err(crate::token::session_ended());
        }
        // Gỡ role không kết thúc phiên: quyền duyệt xét lại riêng.
        self.roles.require_still_held(&transaction, tenant, caller).await?;
        let row = transaction
            .find::<KeyRow>()
            .filter(KeyRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| api_key_not_found(id))?;
        // Điều kiện trạng thái lặp lại trong câu UPDATE: hai người duyệt cùng lúc thì một bên ghi.
        let updated = transaction
            .update::<KeyRow>()
            .set(KeyRow::STATUS, ACTIVE.to_owned())
            .set(KeyRow::APPROVED_BY, Some(caller.user_id()))
            .set(KeyRow::APPROVED_AT, Some(now))
            .filter(KeyRow::ID.eq(id))
            .filter(KeyRow::STATUS.eq(PENDING.to_owned()))
            .exec()
            .await?;
        if updated == 0 {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "auth.api_key_not_pending",
                "The API key `{id}` does not wait for approval: it already works.",
            )
            .with_param("id", id));
        }
        let after = events::ApiKeySnapshot {
            user_id: row.user_id,
            org_id: row.org_id,
            name: row.name.clone(),
            prefix: row.prefix.clone(),
        };
        let event = events::ApiKeyApproved(Change::created(after));
        let subject = Some(format!("auth.api_key:{id}"));
        self.outbox.record(&transaction, tenant, Actor::from(caller), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(api_key_id = %id, "API key approved");
        // Bản vừa commit: trên bản sao trễ key vẫn `pending`, hay chưa có.
        let read = db.read_latest();
        let row = read
            .find::<KeyRow>()
            .filter(KeyRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| api_key_not_found(id))?;
        let permissions = permissions_of(&read, [id]).await?.remove(&id).unwrap_or_default();
        Ok(to_api_key(row, permissions))
    }
}

/// Lỗi khi dùng key còn chờ duyệt.
pub(super) fn pending() -> Error {
    Error::unauthenticated(
        "auth.api_key_pending",
        "This API key waits for an administrator's approval and does not work yet.",
    )
}
