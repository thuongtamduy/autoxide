//! Khoá sửa trang (bước 67): người mở trình sửa giữ khoá [`EDIT_LOCK_SECONDS`] giây, gọi lại
//! để gia hạn; người khác thấy ai đang sửa tới khi nào. Khoá CHỈ ĐỂ BÁO — ghi vẫn kiểm `If-Match`
//! (khoá hết hạn hay ai đó bỏ qua khoá thì phiên bản vẫn chặn ghi đè).
//!
//! Chiếm khoá là MỘT lệnh: `INSERT … ON CONFLICT (tenant_id, entry_id) DO UPDATE … WHERE` khoá cũ
//! đã hết hạn hay của chính người gọi. Hai người cùng chiếm: Postgres xếp hai lệnh trên khoá chính,
//! lệnh sau thấy dòng của lệnh trước và điều kiện sai nên không đổi gì; SQLite chỉ một bên ghi. Sau
//! đó đọc lại dòng để biết ai thắng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::entity::edit_lock::EditLockRow;
use crate::permissions;
use crate::service::{ContentService, entry_not_found, now};

/// Thời gian giữ khoá mỗi lần chiếm hay gia hạn (2 phút, đặc tả bước 67).
pub(crate) const EDIT_LOCK_SECONDS: i64 = 120;

/// Who is editing an entry, and until when.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct EditLock {
    /// The entry being edited.
    pub entry_id: Uuid,
    /// The user holding the lock.
    pub user_id: Uuid,
    /// The API key holding the lock, when the holder works through one (e.g. an agent).
    pub api_key_id: Option<Uuid>,
    /// When the holder first took the lock.
    #[schema(value_type = String, format = DateTime)]
    pub acquired_at: Timestamp,
    /// When the lock lapses unless the holder renews it (`POST` again).
    #[schema(value_type = String, format = DateTime)]
    pub expires_at: Timestamp,
    /// `true` when you hold the lock (same user and same API key).
    pub mine: bool,
}

fn view(row: EditLockRow, principal: &Principal) -> EditLock {
    let mine = holds(&row, principal);
    EditLock {
        entry_id: row.entry_id,
        user_id: row.user_id,
        api_key_id: row.api_key_id,
        acquired_at: row.acquired_at,
        expires_at: row.expires_at,
        mine,
    }
}

fn holds(row: &EditLockRow, principal: &Principal) -> bool {
    row.user_id == principal.user_id() && row.api_key_id == principal.credential_id()
}

/// 409 `content.edit_locked`: người khác đang giữ khoá.
pub(crate) fn locked(lock: &EditLock) -> Error {
    Error::conflict(
        "content.edit_locked",
        "User {user} is editing this page until {until}; try again after that, or ask them to \
         close the editor.",
    )
    .with_param("user", lock.user_id)
    .with_param("until", lock.expires_at.to_string())
}

/// Điều kiện "khoá này của người gọi" (cùng người, cùng API key — NULL so bằng `IS NULL`).
fn owned_by(principal: &Principal) -> Cond<EditLockRow> {
    let key = match principal.credential_id() {
        Some(key) => EditLockRow::API_KEY_ID.eq(Some(key)),
        None => EditLockRow::API_KEY_ID.is_null(),
    };
    Cond::all().with(EditLockRow::USER_ID.eq(principal.user_id())).with(key)
}

/// Khoá còn hiệu lực của mục `id` (không kiểm quyền).
async fn current(
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<Option<EditLock>, Error> {
    let row =
        tenant.db().read().find::<EditLockRow>().filter(EditLockRow::ENTRY_ID.eq(id)).one().await?;
    Ok(row.filter(|row| row.expires_at > now()).map(|row| view(row, principal)))
}

impl ContentService {
    /// Khoá đang có hiệu lực của mục `id`, nếu có. Cần `content.read` (như đọc mục).
    pub(crate) async fn edit_lock(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Option<EditLock>, Error> {
        self.get(tenant, principal, id).await?;
        current(tenant, principal, id).await
    }

    /// Chiếm hay gia hạn khoá sửa của mục `id`. Người khác đang giữ (chưa hết hạn) → 409
    /// `content.edit_locked` kèm người giữ và giờ hết hạn. Cần quyền sửa mục.
    pub(crate) async fn acquire_edit_lock(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<EditLock, Error> {
        let entry = self.require_editable(tenant, principal, id).await?;
        let now = now();
        let expires_at = now + Duration::from_secs(EDIT_LOCK_SECONDS);
        let row = EditLockRow {
            tenant_id: tenant.id().into(),
            entry_id: id,
            user_id: principal.user_id(),
            api_key_id: principal.credential_id(),
            acquired_at: now,
            expires_at,
        };
        let transaction = tenant.db().begin_write().await?;
        // Kiểm lại luật ghi trong transaction (khoá nút, bản mới nhất; kiểm trên kết nối đọc có thể trễ).
        permissions::require_write_in(
            principal,
            &transaction,
            tenant,
            &entry,
            permissions::Need::Write,
        )
        .await?;
        let inserted = transaction
            .insert(row.clone())
            .on_conflict_do_nothing([EditLockRow::TENANT_ID.key(), EditLockRow::ENTRY_ID.key()])
            .exec()
            .await?;
        let stored = if inserted > 0 {
            row
        } else {
            // Đã có dòng: khoá nó rồi chỉ đè khi nó đã hết hạn hay là của chính người gọi. Gia hạn giữ
            // `acquired_at` cũ; chiếm lại khoá hết hạn của người khác thì `acquired_at` mới.
            let held = transaction
                .find::<EditLockRow>()
                .for_update()
                .filter(EditLockRow::ENTRY_ID.eq(id))
                .one()
                .await?
                .ok_or_else(|| entry_not_found(id))?;
            let takeover = held.expires_at <= now;
            if takeover || holds(&held, principal) {
                let acquired_at = if takeover { now } else { held.acquired_at };
                transaction
                    .update::<EditLockRow>()
                    .set(EditLockRow::USER_ID, principal.user_id())
                    .set(EditLockRow::API_KEY_ID, principal.credential_id())
                    .set(EditLockRow::EXPIRES_AT, expires_at)
                    .set(EditLockRow::ACQUIRED_AT, acquired_at)
                    .filter(EditLockRow::ENTRY_ID.eq(id))
                    .exec()
                    .await?;
                EditLockRow { acquired_at, ..row }
            } else {
                held
            }
        };
        transaction.commit().await?;
        let lock = view(stored, principal);
        if lock.mine { Ok(lock) } else { Err(locked(&lock)) }
    }

    /// Nhả khoá sửa của mục `id`. Không có khoá hay khoá đã hết hạn: không làm gì. Người khác đang
    /// giữ → 409 `content.edit_locked` (không nhả hộ người khác). Chỉ xoá khoá của chính người gọi, không đổi mục: chỉ
    /// cần thấy được mục (luật đọc) — nút đang khoá hay mục ngoài nhánh vẫn nhả được.
    pub(crate) async fn release_edit_lock(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        permissions::require_create(principal)?;
        let entry = self.load_checked(tenant, id, None).await?;
        permissions::require_org_reading(principal, tenant, &entry, permissions::Need::Write)
            .await?;
        let transaction = tenant.db().begin_write().await?;
        let removed = transaction
            .delete::<EditLockRow>()
            .filter(EditLockRow::ENTRY_ID.eq(id))
            .filter(owned_by(principal))
            .exec()
            .await?;
        transaction.commit().await?;
        if removed > 0 {
            return Ok(());
        }
        match current(tenant, principal, id).await? {
            Some(lock) if !lock.mine => Err(locked(&lock)),
            _ => Ok(()),
        }
    }

    /// Mục `id` có và người gọi sửa được nó (thấy được trước, của mình sau: không lộ mục người gọi không thấy).
    async fn require_editable(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<crate::entries::Entry, Error> {
        permissions::require_create(principal)?;
        let entry = self.load_checked(tenant, id, None).await?;
        permissions::require_org(principal, tenant, &entry, permissions::Need::Write).await?;
        permissions::require_write(principal, &entry)?;
        Ok(entry)
    }
}
