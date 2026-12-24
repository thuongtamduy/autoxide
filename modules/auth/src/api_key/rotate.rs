//! Xoay vòng API key không gián đoạn: tạo key mới cùng tên, permission, nút, dải IP và
//! loại với key cũ; key cũ còn chạy thêm `overlap_hours` giờ (mặc định 24) rồi hết hạn, đủ để máy
//! đổi sang key mới mà không có lúc nào không gọi được.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::entity::KeyRow;
use super::service::{
    ApiKeyService, CreatedApiKey, KeyKind, NewApiKey, Reauth, api_key_not_found, permissions_of,
};

/// Số giờ dài nhất key cũ còn chạy song song với key mới.
pub(super) const MAX_OVERLAP_HOURS: u32 = 72;

/// Key cũ bị thay: `id`, hết hạn lúc `until`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Replacing {
    pub id: Uuid,
    pub until: Timestamp,
    /// Trạng thái của key cũ: key mới giữ nguyên (cấu hình y hệt, không cần duyệt lại).
    pub status: &'static str,
}

/// Yêu cầu xoay vòng một key.
#[derive(Debug, Clone)]
pub(crate) struct Rotation {
    /// Số giờ key cũ còn chạy (0 tới [`MAX_OVERLAP_HOURS`]); 0: thôi chạy ngay.
    pub overlap_hours: u32,
    /// Hạn của key mới; `None`: hạn dài nhất cho phép.
    pub expires_at: Option<Timestamp>,
    /// Xác nhận lại như lúc tạo key: mật khẩu hiện tại, hay một yếu tố thứ hai.
    pub current_password: String,
    pub second_factor: Option<Reauth>,
}

impl ApiKeyService {
    /// Thay key `id` của bên gọi bằng key mới; trả key mới kèm secret (chỉ có ở đây).
    pub(crate) async fn rotate(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
        rotation: Rotation,
    ) -> Result<CreatedApiKey, Error> {
        // Kiểm credential TRƯỚC khi tra key: API key hay token OAuth nhận cùng một lỗi dù id có là key của chủ hay
        // không — không dò được key nào tồn tại (UT-2).
        if !caller.is_session() {
            return Err(Error::forbidden(
                "auth.api_key_cannot_create_keys",
                "An API key cannot create API keys: a leaked key must not be able to make \
                 more. Sign in with a password to create keys.",
            ));
        }
        let read = tenant.db().read();
        let old = read
            .find::<KeyRow>()
            .filter(KeyRow::ID.eq(id))
            .filter(KeyRow::USER_ID.eq(caller.user_id()))
            .one()
            .await?
            .ok_or_else(|| api_key_not_found(id))?;
        if rotation.overlap_hours > MAX_OVERLAP_HOURS {
            return Err(Error::validation(vec![
                FieldError::new(
                    "overlap_hours",
                    "range",
                    "must be between 0 and {max_overlap_hours}",
                )
                .with_param("max_overlap_hours", MAX_OVERLAP_HOURS),
            ]));
        }
        let permissions = permissions_of(&read, [old.id]).await?.remove(&old.id);
        let allowed_ips = super::rules::parse_stored(old.allowed_ips.as_deref())
            .iter()
            .map(ToString::to_string)
            .collect();
        // Key chỉ bản ghi đã chọn: key mới giữ đúng các bản ghi đó (kiểm lại với quyền hiện tại của chủ key).
        // Cờ chép tường minh: key cũ rào thì key mới rào, kể cả khi không còn bản ghi nào (khi đó không thấy gì).
        let records = if old.records_only {
            let shares = self.shares.as_ref().ok_or_else(|| {
                Error::internal("API key records need the kernel's share service")
            })?;
            Some(shares.of_key(tenant, old.id).await?)
        } else {
            None
        };
        let input = NewApiKey {
            records,
            name: old.name.clone(),
            kind: autoxide_kernel::access::ActorKind::of_key(&old.kind),
            permissions: permissions.unwrap_or_default(),
            // Key cũ không gắn nút (dữ liệu rất cũ) thì key mới cũng không.
            org_id: old.org_id,
            expires_at: rotation.expires_at,
            allowed_ips,
            current_password: rotation.current_password,
            second_factor: rotation.second_factor,
        };
        let until = Timestamp::now() + Duration::from_hours(i64::from(rotation.overlap_hours));
        let status = if old.status == super::approval::PENDING {
            super::approval::PENDING
        } else {
            super::approval::ACTIVE
        };
        let replacing = Replacing { id, until, status };
        self.create_replacing(tenant, caller, super::KeyOwner::Creator, input, Some(replacing))
            .await
    }
}

/// Đặt hạn cho key cũ trong transaction tạo key mới: `until`, trừ khi nó vốn hết hạn sớm hơn. Key
/// đã bị thu hồi (xoá) giữa chừng thì hỏng cả lần xoay: không tạo key thay cho thứ không còn.
pub(super) async fn retire(
    transaction: &TenantTx,
    tenant: &TenantContext,
    owner: Uuid,
    replacing: &Replacing,
) -> Result<(), Error> {
    let row = transaction
        .find::<KeyRow>()
        .filter(KeyRow::ID.eq(replacing.id))
        .filter(KeyRow::USER_ID.eq(owner))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| api_key_not_found(replacing.id))?;
    let until = row.expires_at.map_or(replacing.until, |at| at.min(replacing.until));
    transaction
        .update::<KeyRow>()
        .set(KeyRow::EXPIRES_AT, Some(until))
        // Đã có key thay: không báo "sắp hết hạn" cho key cũ.
        .set(KeyRow::EXPIRY_NOTICED_AT, Some(autoxide_kernel::time::Timestamp::now()))
        .filter(KeyRow::ID.eq(replacing.id))
        .exec()
        .await?;
    // Bản ghi của key cũ hết hạn cùng key cũ.
    let key = autoxide_kernel::unstable::access::ShareSubject::ApiKey(replacing.id);
    autoxide_kernel::unstable::access::Shares::expire_subject(transaction, tenant, key, until)
        .await?;
    Ok(())
}
