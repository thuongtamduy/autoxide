//! Tài khoản khẩn cấp (break-glass): tài khoản giữ role `admin` dựng sẵn ở nút gốc, dành cho lúc mọi
//! đường khác hỏng (mất nhà cung cấp đăng nhập, khoá nhầm mọi quản trị viên). Đánh dấu / bỏ dấu chỉ người có mọi
//! permission làm được, vừa xác nhận lại danh tính; MỖI lần tài khoản đó đăng nhập ghi event
//! `auth.emergency_sign_in` (cùng transaction với phiên) để mọi quản trị viên được báo và kiểm.

use autoxide_kernel::db::{Record, TenantKey, TenantTx};

use super::*;

/// Một tài khoản khẩn cấp.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_emergency_accounts", scope = tenant)]
pub(crate) struct EmergencyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

/// Tên việc trong lỗi xác nhận lại.
const ACTION: &str = "auth.emergency_account";

impl RoleService {
    /// Đánh dấu (`true`) hay bỏ dấu tài khoản khẩn cấp cho người `user_id`.
    pub(crate) async fn set_emergency(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        emergency: bool,
    ) -> Result<(), Error> {
        crate::access::require_session(actor)?;
        if !actor.has_all_permissions() {
            return Err(Error::forbidden(
                "auth.emergency_admin_only",
                "Only an administrator holding every permission marks emergency accounts.",
            ));
        }
        actor.require_fresh_named(ACTION)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng tài khoản trước: xoá tài khoản hay đổi role chạy song song nối đuôi, không để lại dấu của người đã xoá.
        crate::user::lock_row_in(&transaction, user_id).await?;
        self.require_still_held(&transaction, tenant, actor).await?;
        let staff = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .exists()
            .await?;
        if !staff {
            transaction.rollback().await?;
            return Err(crate::user::user_not_found(user_id));
        }
        let held = transaction
            .find::<EmergencyRow>()
            .filter(EmergencyRow::USER_ID.eq(user_id))
            .exists()
            .await?;
        if emergency == held {
            transaction.rollback().await?;
            return Ok(());
        }
        if emergency {
            if !holds_admin(&transaction, tenant, user_id).await? {
                transaction.rollback().await?;
                return Err(Error::conflict(
                    "auth.emergency_needs_admin",
                    "An emergency account must hold the built-in `admin` role at the root unit; \
                     give it that role first.",
                ));
            }
            transaction
                .insert(EmergencyRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id,
                    created_by: Some(actor.user_id()),
                    created_at: Timestamp::now(),
                })
                .exec()
                .await?;
        } else {
            transaction
                .delete::<EmergencyRow>()
                .filter(EmergencyRow::USER_ID.eq(user_id))
                .exec()
                .await?;
        }
        let event = events::EmergencyAccountSet(Change::updated(
            events::EmergencyMark { emergency: held },
            events::EmergencyMark { emergency },
        ));
        self.outbox
            .record(&transaction, tenant, Actor::from(actor), events::user_subject(user_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::warn!(user_id = %user_id, emergency, "emergency account mark changed");
        Ok(())
    }

    /// Một trang tài khoản khẩn cấp của khách (keyset trên khoá chính).
    pub(crate) async fn emergency_page(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        page: &PageRequest,
    ) -> Result<Page<EmergencyRow>, Error> {
        // Tài khoản khẩn cấp luôn là quản trị viên ở nút gốc: của cả khách.
        require_whole_tenant(caller, &crate::permissions::USERS_READ)?;
        tenant.db().read().find::<EmergencyRow>().page(EmergencyRow::ID, page).await
    }
}

/// `user_id` là tài khoản khẩn cấp (break-glass). Bản vừa commit: dấu vừa gỡ có hiệu lực ngay.
pub(crate) async fn is_emergency(tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
    tenant
        .db()
        .read_latest()
        .find::<EmergencyRow>()
        .filter(EmergencyRow::USER_ID.eq(user_id))
        .exists()
        .await
}

/// Bỏ dấu của người `user_id` vừa bị xoá, trong `transaction` của lệnh xoá.
pub(crate) async fn forget_user_in(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction.delete::<EmergencyRow>().filter(EmergencyRow::USER_ID.eq(user_id)).exec().await?;
    Ok(())
}

/// Người `user_id` giữ role `admin` dựng sẵn ở nút gốc.
async fn holds_admin(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<bool, Error> {
    let root = root_of(tenant.id()).as_uuid();
    let admin = transaction.sub(RoleRow::ID).filter(RoleRow::ALL_PERMISSIONS.eq(true));
    transaction
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ORG_ID.eq(Some(root)))
        .filter(UserRoleRow::ELIGIBLE.eq(false))
        .filter(UserRoleRow::ROLE_ID.in_sub(admin))
        .exists()
        .await
}

/// Trong transaction mở phiên của người `user_id`: tài khoản khẩn cấp thì ghi event `auth.emergency_sign_in`.
pub(crate) async fn record_emergency_sign_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    user_id: Uuid,
    method: &str,
) -> Result<(), Error> {
    let emergency = transaction
        .find::<EmergencyRow>()
        .filter(EmergencyRow::USER_ID.eq(user_id))
        .exists()
        .await?;
    if emergency {
        tracing::warn!(user_id = %user_id, method, "emergency account signed in");
        let event =
            events::EmergencySignIn { after: events::SignInMethod { method: method.to_owned() } };
        outbox
            .record(
                transaction,
                tenant,
                Actor::user(user_id),
                events::user_subject(user_id),
                &event,
            )
            .await?;
    }
    Ok(())
}
