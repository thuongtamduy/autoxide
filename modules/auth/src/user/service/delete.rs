//! Xoá hẳn một tài khoản: nhân sự qua `DELETE /users/{id}`, người dùng cuối qua
//! `DELETE /end-users/{id}`, chính mình qua `DELETE /me`, tài khoản dịch vụ qua `DELETE /service-accounts/{id}`.
//! Một đường cho tất cả (tách khỏi `service.rs` theo trách nhiệm): dữ liệu đi kèm và event cho module khác như nhau.

use autoxide_kernel::access::Realm;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{self, UserRow, realm_of};
use super::{UserService, not_a_person, revoke_durable_grants_in, user_not_found};
use crate::deleted_accounts::Deletion;
use crate::events;
use crate::role::{AdminsBefore, By};

impl UserService {
    /// Chia sẻ bản ghi của kernel (`None`: chương trình không có): xoá tài khoản kết thúc quyền tạm của nó, rút luôn
    /// chia sẻ người đó làm lúc giữ quyền tạm.
    pub(crate) fn with_shares(
        mut self,
        shares: Option<std::sync::Arc<autoxide_kernel::unstable::access::Shares>>,
    ) -> Self {
        self.shares = shares;
        self
    }

    /// Nơi hỏi người vừa bị xoá tài khoản còn tài khoản ở khách khác không (`deleted_accounts.rs`). Không có thì lần xoá ở lại "chưa xác nhận": không ai hỏi lại.
    pub(crate) fn with_tenants(mut self, tenants: TenantDirectory) -> Self {
        self.tenants = Some(tenants);
        self
    }

    /// Xoá hẳn người dùng `id` (người thật) cùng mọi dữ liệu của nó trong module `auth` (phiên, key,
    /// passkey, MFA… xoá theo foreign key; token đặt lại mật khẩu và xác minh email trong
    /// bảng `auth_tokens` của kernel thì xoá ở đây, cùng transaction). Phát event [`USER_DELETED`] trong cùng
    /// transaction để các module khác xoá phần dữ liệu của người đó. Không xoá được
    /// admin cuối cùng còn hoạt động. Tài khoản dịch vụ: `auth.not_a_person` (xoá ở `/service-accounts/{id}`).
    ///
    /// [`USER_DELETED`]: autoxide_kernel::privacy::USER_DELETED
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        self.delete_account(tenant, actor, id, entity::PERSON, None).await
    }

    /// Như [`delete`](Self::delete) cho tài khoản loại `kind` (`entity::PERSON` / `entity::SERVICE`). Tài khoản dịch vụ:
    /// mọi API key của nó bị thu hồi (mỗi key một event) và event `auth.service_account_deleted`, trong cùng transaction.
    /// `expected`: phiên bản (`updated_at`) người gọi đã đọc; khác thì 412, không xoá gì.
    pub(crate) async fn delete_account<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        id: Uuid,
        kind: &str,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        self.delete_unless(tenant, by.into(), id, kind, expected, false).await.map(|_| ())
    }

    /// Job dọn: xoá tài khoản tự đăng ký `id` CHỈ KHI, xét dưới khoá dòng trong chính transaction xoá, nó vẫn là đăng ký
    /// bỏ dở — còn dấu chờ, email chưa xác minh, chưa từng đăng nhập, không giữ role. `false`: không còn như vậy, không
    /// xoá gì.
    pub(crate) async fn delete_abandoned_signup(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<bool, Error> {
        let by = By::Actor(Actor::system());
        self.delete_unless(tenant, by, id, entity::PERSON, None, true).await
    }

    async fn delete_unless(
        &self,
        tenant: &TenantContext,
        by: By<'_>,
        id: Uuid,
        kind: &str,
        expected: Option<Timestamp>,
        abandoned_only: bool,
    ) -> Result<bool, Error> {
        let actor = by.actor();
        // Trước transaction: sổ khách ở database điều khiển. Không đọc được thì hỏi lại sau khi xoá, như người có thể còn tài khoản khác.
        let last_account = match &self.tenants {
            Some(tenants) => crate::deleted_accounts::is_only_account(tenants, tenant, id)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(user_id = %id, code = error.code(), "the tenant register cannot be read while an account is deleted");
                    false
                }),
            None => false,
        };
        let all_staff = self.mfa_policy.all_staff(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, id).await?;
        // Dòng người dùng trước (khoá tới hết transaction), role toàn quyền sau (xem `update`).
        let found =
            transaction.find::<UserRow>().filter(UserRow::ID.eq(id)).for_update().one().await?;
        let row = match found {
            Some(row) if row.kind == kind => row,
            found => {
                transaction.rollback().await?;
                return Err(match found {
                    // Đúng tài khoản nhưng sai đường: người thật xoá ở `/users`, tài khoản dịch vụ ở `/service-accounts`.
                    Some(_) if kind == entity::PERSON => not_a_person(id),
                    _ if kind == entity::SERVICE => crate::service_account::not_found(id),
                    _ => user_not_found(id),
                });
            }
        };
        if expected.is_some_and(|expected| expected != row.updated_at) {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        if abandoned_only && !abandoned_in(&transaction, &row).await? {
            transaction.rollback().await?;
            return Ok(false);
        }
        let admins = AdminsBefore::before(&transaction, all_staff).await?;
        // Lần kích hoạt role: không có foreign key; kết thúc, rút yêu cầu duyệt còn chờ và chia sẻ làm bằng quyền tạm.
        // Trước mọi lệnh đụng dòng chia sẻ (thu hồi key bên dưới): như người tự kết thúc kích hoạt (khoá lần kích hoạt
        // rồi mới tới khoá ghi chia sẻ của khách), không khoá chéo trên Postgres.
        self.end_temporary_access(&transaction, tenant, actor, id).await?;
        // Thu hồi từng key trước khi xoá dòng (foreign key cũng xoá, nhưng không để lại event, và chia sẻ cho key — dòng
        // của kernel — ở lại mang id key): audit log ghi rõ key nào chết cùng tài khoản.
        crate::api_key::revoke_all_in(&transaction, tenant, &self.outbox, actor, id).await?;
        if row.kind == entity::SERVICE {
            let event =
                events::ServiceAccountDeleted { before: super::service_account_snapshot(&row) };
            let subject = events::user_subject(id);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        transaction.delete::<UserRow>().filter(UserRow::ID.eq(id)).exec().await?;
        let deletion = Deletion { staff: realm_of(&row.realm) == Realm::Staff, last_account };
        crate::deleted_accounts::record(&transaction, tenant, id, deletion).await?;
        if let Err(error) = admins.ensure_kept(&transaction).await {
            transaction.rollback().await?;
            return Err(error);
        }
        // Lời mời, mã đồng ý và phiên "xem như": không có foreign key, dọn cùng transaction.
        let verified = row.email_verified_at.map(|_| row.email.as_str());
        crate::invitation::forget_user_in(&transaction, tenant, id, verified).await?;
        crate::view_as::forget_user_in(&transaction, tenant, &self.outbox, actor, id).await?;
        autoxide_kernel::unstable::tokens::OneTimeTokens::new("auth")
            .forget(&transaction, tenant, &id.to_string())
            .await?;
        // Dấu tài khoản khẩn cấp và lịch sử kích hoạt role (kèm lý do gõ tay): không có foreign key.
        crate::role::emergency::forget_user_in(&transaction, id).await?;
        crate::role::activation::forget_user_in(&transaction, id).await?;
        // Lần xác thực danh tính người này đã ghi cho người khác: ở lại, bỏ ID của họ.
        crate::identity_verification::forget_recorder_in(&transaction, id).await?;
        // Vai người cấu hình nhà cung cấp đăng nhập: không để lại thứ mồ côi.
        revoke_durable_grants_in(&transaction, tenant, &self.outbox, actor, id, "deleted").await?;
        // Client OAuth đã duyệt: vừa thu hồi ở câu trên (kèm event), nay bỏ cả dòng.
        crate::oauth::forget_user_in(&transaction, id).await?;
        // Liên kết đăng nhập ngoài: không có foreign key, xoá cùng transaction. Sau dòng nhà cung cấp (câu trên): cùng thứ tự
        // khoá với lệnh sửa / xoá nhà cung cấp, không khoá chéo trên Postgres.
        crate::oidc::identity::delete_for_user(&transaction, id).await?;
        // Chỉ ghi id: audit log không giữ lại email hay tên của người đã xin xoá. Module khác xoá phần dữ liệu về tài
        // khoản này (kể cả tài khoản dịch vụ: bản ghi nó tạo bằng key).
        let event = events::UserDeleted { before: events::DeletedUser { id } };
        self.outbox.record(&transaction, tenant, actor, events::user_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %id, "user deleted");
        // Tài khoản đã xoá xong: không hỏi được các khách khác thì người xoá không phải chờ. Không ai hỏi lại sau.
        if let Some(tenants) = self.tenants.as_ref().filter(|_| !last_account)
            && let Err(error) = crate::deleted_accounts::confirm_last(tenants, tenant, id).await
        {
            tracing::info!(user_id = %id, code = error.code(), "not every tenant could be asked for another account of a deleted user; data recorded about them later stays until it is erased on request");
        }
        Ok(true)
    }
}

/// `row` (dòng đã khoá) vẫn là đăng ký bỏ dở: còn dấu chờ, chưa xác minh, chưa từng đăng nhập, không giữ role.
async fn abandoned_in(
    transaction: &autoxide_kernel::db::TenantTx,
    row: &UserRow,
) -> Result<bool, Error> {
    if row.email_verified_at.is_some() || row.last_sign_in_at.is_some() {
        return Ok(false);
    }
    if !crate::pending_registration::is_pending_in(transaction, row.id).await? {
        return Ok(false);
    }
    let has_role = transaction
        .find::<crate::role::entity::UserRoleRow>()
        .filter(crate::role::entity::UserRoleRow::USER_ID.eq(row.id))
        .exists()
        .await?;
    Ok(!has_role)
}
