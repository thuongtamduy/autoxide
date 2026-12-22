//! Tài khoản đã xác thực danh tính (bảng `auth_identity_verification`): mức, nhà cung cấp, lúc xác thực, chủ tự xác nhận
//! hay người khác ghi hộ. KHÔNG có số định danh, họ tên, ngày sinh.
//!
//! - Ghi: module nối nhà cung cấp (repo riêng) gọi hợp đồng ổn định [`IdentityRecorder`] của kernel. `auth` không gọi
//!   mạng, không biết nhà cung cấp nào.
//! - Đọc: module khác qua `AccountVerification::identity`; chủ tài khoản và quản trị viên qua REST / MCP.
//! - Không bao giờ dùng để đăng nhập, khôi phục tài khoản hay làm yếu tố thứ hai (NĐ 69/2024/NĐ-CP Điều 19 khoản 4: kết
//!   quả xác thực không có giá trị làm yếu tố xác thực trong giao dịch khác).
//! - Mã tham chiếu của nhà cung cấp chỉ lưu HMAC gắn với khách, tài khoản và nhà cung cấp: bảng bị lộ thì không dò
//!   ngược, không nối được hai tài khoản của cùng một người.

use autoxide_kernel::access::{IdentityLevel, IdentityRecorder, IdentityVerification};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::events;
use crate::user::entity::{SERVICE, UserRow};

/// Mục đích của khoá băm mã tham chiếu (dẫn từ khoá gốc, theo khách).
const REFERENCE_KEY_PURPOSE: &str = "auth/identity-reference/v1";

/// Lý do gỡ trong `auth.identity_verification_removed`.
pub(crate) const BY_PROVIDER: &str = "provider";
pub(crate) const BY_ADMINISTRATOR: &str = "administrator";
pub(crate) const LOCKED_OUT: &str = "locked_out";

/// Một dòng của `auth_identity_verification`.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_identity_verification", scope = tenant)]
pub(crate) struct IdentityVerificationRow {
    #[record(primary_key)]
    pub user_id: Uuid,
    pub tenant_id: TenantKey,
    /// `IdentityLevel::code`.
    pub level: String,
    /// Chủ tài khoản tự xác nhận với nhà cung cấp; `false`: người khác ghi hộ.
    pub by_owner: bool,
    pub provider: String,
    pub verified_at: Timestamp,
    /// HMAC-SHA256 (hex) của mã tham chiếu; không bao giờ mã thô.
    pub reference_hash: Option<String>,
}

impl IdentityVerificationRow {
    /// Dòng đã lưu ở dạng của hợp đồng. Mức lạ (bản mới hơn ghi, rồi lùi phiên bản) coi là `Other`: không bao giờ đọc
    /// thành "đã liên kết định danh điện tử".
    fn verification(&self) -> Result<IdentityVerification, Error> {
        let level = IdentityLevel::from_code(&self.level).unwrap_or(IdentityLevel::Other);
        if self.by_owner {
            IdentityVerification::by_owner(level, &self.provider, self.verified_at)
        } else {
            IdentityVerification::by_operator(level, &self.provider, self.verified_at)
        }
    }

    fn snapshot(&self) -> events::IdentitySnapshot {
        events::IdentitySnapshot {
            level: self.level.clone(),
            by_owner: self.by_owner,
            provider: self.provider.clone(),
            verified_at: self.verified_at,
        }
    }
}

pub(crate) struct IdentityVerificationService {
    pub secrets: SecretKey,
    pub outbox: Outbox,
}

/// Danh tính của tài khoản `user_id` đã xác thực ra sao, bản vừa commit (`read_latest`): module hỏi ngay trước khi cho
/// làm, bản sao trễ thì tài khoản vừa bị gỡ vẫn làm được.
pub(crate) async fn current(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Option<IdentityVerification>, Error> {
    latest_row(tenant, user_id).await?.map(|row| row.verification()).transpose()
}

async fn latest_row(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Option<IdentityVerificationRow>, Error> {
    let latest = tenant.db().read_latest();
    latest
        .find::<IdentityVerificationRow>()
        .filter(IdentityVerificationRow::USER_ID.eq(user_id))
        .one()
        .await
}

impl IdentityVerificationService {
    /// Quản trị viên gỡ xác thực của `user_id` (người gọi đã kiểm quyền), của nhà cung cấp nào cũng gỡ. Không có thì
    /// không đổi gì.
    pub(crate) async fn remove_by_administrator(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        remove_in(&transaction, tenant, &self.outbox, actor, user_id, BY_ADMINISTRATOR).await?;
        transaction.commit().await
    }
}

#[autoxide_kernel::async_trait]
impl IdentityRecorder for IdentityVerificationService {
    async fn record(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        identity: IdentityVerification,
        reference: Option<&str>,
    ) -> Result<(), Error> {
        // Khoá băm lấy TRƯỚC transaction ghi: lần đầu trong tiến trình có thể phải đọc khoá gốc từ database.
        let reference_hash = match reference.map(str::trim).filter(|given| !given.is_empty()) {
            Some(reference) => {
                let key = self.secrets.derive_for(tenant.id(), REFERENCE_KEY_PURPOSE).await?;
                Some(hash_with(&key, user_id, identity.provider(), reference))
            }
            None => None,
        };
        // Đồng hồ nhà cung cấp chạy nhanh: không lưu giờ ở tương lai. Cắt về micro giây (độ chính xác của Postgres): không
        // thì giờ có nano giây đọc lại thành khác, ghi lại y hệt sinh thêm event.
        let given = identity.verified_at();
        let verified_at = Timestamp::from_unix_micros(given.as_unix_micros())
            .unwrap_or(given)
            .min(Timestamp::now());
        let row = IdentityVerificationRow {
            user_id,
            tenant_id: TenantKey::new(tenant.id()),
            level: identity.level().code().to_owned(),
            by_owner: identity.is_by_owner(),
            provider: identity.provider().to_owned(),
            verified_at,
            reference_hash,
        };
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng tài khoản: hai lần ghi đồng thời (chưa có dòng xác thực nào để khoá) và lần khoá / nhận / xoá tài
        // khoản xét lần lượt, nên `before` của event luôn đúng.
        let user = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| crate::user::user_not_found(user_id))?;
        if user.kind == SERVICE {
            return Err(crate::user::not_a_person(user_id));
        }
        // Tài khoản tự đăng ký chưa xác minh email có thể là của người giữ chỗ email người khác.
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            return Err(crate::pending_registration::verify_email_first());
        }
        let before = locked_row(&transaction, user_id).await?;
        if before.as_ref() == Some(&row) {
            return Ok(());
        }
        let after = row.snapshot();
        transaction
            .insert(row)
            .on_conflict_update(
                [IdentityVerificationRow::USER_ID.key()],
                [
                    IdentityVerificationRow::LEVEL.updated(),
                    IdentityVerificationRow::BY_OWNER.updated(),
                    IdentityVerificationRow::PROVIDER.updated(),
                    IdentityVerificationRow::VERIFIED_AT.updated(),
                    IdentityVerificationRow::REFERENCE_HASH.updated(),
                ],
            )
            .exec()
            .await?;
        let before = before.map(|row| row.snapshot());
        // Chỉ mã tham chiếu đổi: module khác không cần biết.
        if before.as_ref() != Some(&after) {
            let event = events::IdentityVerified { before, after };
            self.outbox
                .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
                .await?;
        }
        transaction.commit().await
    }

    async fn remove(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        provider: &str,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Kiểm nhà cung cấp dưới khoá: nhà cung cấp cũ báo gỡ muộn không gỡ nhầm lần xác thực mới của bên khác.
        let current = locked_row(&transaction, user_id).await?;
        if current.is_none_or(|row| row.provider != provider) {
            return Ok(false);
        }
        let removed =
            remove_in(&transaction, tenant, &self.outbox, actor, user_id, BY_PROVIDER).await?;
        transaction.commit().await?;
        Ok(removed)
    }

    async fn matches_reference(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &str,
        reference: &str,
    ) -> Result<bool, Error> {
        let Some(row) = latest_row(tenant, user_id).await?.filter(|row| row.provider == provider)
        else {
            return Ok(false);
        };
        let Some(stored) = row.reference_hash else {
            return Ok(false);
        };
        // Mọi khoá còn kiểm được: đổi khoá gốc không làm mất khả năng đối soát khi khoá cũ còn ở `_PREVIOUS`.
        let keys = self.secrets.verification_keys_for(tenant.id(), REFERENCE_KEY_PURPOSE).await?;
        Ok(keys.iter().any(|key| {
            let given = hash_with(key, user_id, provider, reference.trim());
            autoxide_kernel::unstable::provider::constant_time_eq(
                given.as_bytes(),
                stored.as_bytes(),
            )
        }))
    }
}

/// Dòng của `user_id`, khoá tới hết `transaction`.
async fn locked_row(
    transaction: &TenantTx,
    user_id: Uuid,
) -> Result<Option<IdentityVerificationRow>, Error> {
    transaction
        .find::<IdentityVerificationRow>()
        .filter(IdentityVerificationRow::USER_ID.eq(user_id))
        .for_update()
        .one()
        .await
}

/// Gỡ xác thực danh tính của `user_id` trong `transaction` và ghi `auth.identity_verification_removed` với lý do
/// `reason`. `false`: không có gì để gỡ.
pub(crate) async fn remove_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    reason: &str,
) -> Result<bool, Error> {
    let Some(row) = locked_row(transaction, user_id).await? else {
        return Ok(false);
    };
    transaction
        .delete::<IdentityVerificationRow>()
        .filter(IdentityVerificationRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    let event = events::IdentityVerificationRemoved {
        before: row.snapshot(),
        after: events::RemovedIdentity { reason: reason.to_owned() },
    };
    outbox.record(transaction, tenant, actor, events::user_subject(user_id), &event).await?;
    Ok(true)
}

/// Tên nhà cung cấp không chứa `:` (`IdentityVerification` kiểm), nên ghép bằng `:` không nhập nhằng.
fn hash_with(key: &[u8; 32], user_id: Uuid, provider: &str, reference: &str) -> String {
    use autoxide_kernel::unstable::provider::{hex, hmac_sha256};
    hex(&hmac_sha256(key, format!("{user_id}:{provider}:{reference}").as_bytes()))
}
