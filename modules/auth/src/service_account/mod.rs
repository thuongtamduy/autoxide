//! Tài khoản dịch vụ (service account): danh tính không phải người — không đăng nhập, không mật khẩu, không email hay
//! dữ liệu cá nhân; chỉ có role được gán và API key của nó. Là một dòng `auth_user` với `kind = service`, nên role,
//! membership, hàng rào của key, audit (`actor_name`, `created_by`) dùng lại nguyên như với người.
//!
//! Bất biến (kiểm ở đây và ở `user`, `role`, `api_key`): email rỗng, `password_hash` NULL, realm `staff`; không giữ
//! role `admin` hay role đòi MFA; key của nó luôn loại `service` (và chỉ nó có key loại đó), nên
//! `actor_kind() == Service` ⇔ bên gọi là tài khoản dịch vụ.

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::User;
use crate::events;
use crate::permissions::{SERVICE_ACCOUNTS_MANAGE, SERVICE_ACCOUNTS_READ};
use crate::role::RoleService;
use crate::user::entity::{self, SERVICE, UserRow};
use crate::user::{UserChanges, UserService};

#[cfg(test)]
mod tests;

/// Số tài khoản dịch vụ tối đa của một khách (kể cả đang khoá). Không tính vào hạn mức nhân sự (`auth.members`).
pub(crate) const MAX_PER_TENANT: u64 = 50;

/// Service của tài khoản dịch vụ. REST và tool MCP gọi chung; key của nó tạo ở `ApiKeyService::create_for_service_account`.
/// Không giữ gì riêng: mượn service người dùng và role (`'a`: chỉ sống trong một lần gọi).
pub(crate) struct ServiceAccounts<'a> {
    pub users: &'a UserService,
    pub roles: &'a RoleService,
}

/// Thay đổi một tài khoản dịch vụ; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct ServiceAccountChanges {
    pub name: Option<String>,
    /// `true`: khoá (thu hồi mọi API key của nó); `false`: mở khoá (key cũ không sống lại).
    pub disabled: Option<bool>,
}

impl ServiceAccounts<'_> {
    /// Một trang tài khoản dịch vụ, mới tạo trước (mặc định). Index `auth_user_kind_list_idx` (tenant_id, kind, id).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<User>, Error> {
        principal.require(&SERVICE_ACCOUNTS_READ)?;
        let read = tenant.db().read();
        let page = read
            .find::<UserRow>()
            .filter(UserRow::KIND.eq(SERVICE.to_owned()))
            .filter(crate::role::visible_accounts(&read, tenant, principal, UserRow::ID))
            .page(UserRow::ID, page)
            .await?;
        Ok(page.map(User::from))
    }

    /// Tài khoản dịch vụ `id`; người thật hay không có: `auth.service_account_not_found`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<User, Error> {
        principal.require(&SERVICE_ACCOUNTS_READ)?;
        self.roles.require_visible(tenant, principal, &SERVICE_ACCOUNTS_READ, id).await?;
        find(tenant, id).await
    }

    /// Tạo tài khoản dịch vụ tên `name`, chưa có role nào (gán bằng `PUT /users/{id}/memberships`).
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        name: String,
    ) -> Result<User, Error> {
        // Tài khoản mới chưa ở đơn vị nào, là của cả khách.
        crate::role::require_whole_tenant(principal, &SERVICE_ACCOUNTS_MANAGE)?;
        let name = name.trim().to_owned();
        if let Some(problem) = crate::user::check_name(&name) {
            return Err(Error::validation(vec![problem]));
        }
        let transaction = tenant.db().begin_write().await?;
        // Trần đếm trong transaction, sau khoá các role toàn quyền của khách (khoá chung của module): các lần tạo đồng
        // thời nối đuôi nhau, không cùng thấy "còn một chỗ" (SQLite vốn một bên ghi). An toàn vì mọi khách luôn có dòng
        // role `admin`: migration tạo cho khách mặc định, `AdminRoleSeed` gieo cho khách mới, và role toàn quyền không
        // xoá được (`delete_checked` trả `auth.role_builtin`) — câu `UPDATE` khoá luôn khoá trúng một dòng. Không có
        // dòng người dùng nào bị khoá trước đó, nên đúng thứ tự khoá chung.
        crate::role::lock_admin_roles(&transaction).await?;
        let count = transaction
            .find::<UserRow>()
            .filter(UserRow::KIND.eq(SERVICE.to_owned()))
            .count()
            .await?;
        if u64::try_from(count).unwrap_or(u64::MAX) >= MAX_PER_TENANT {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "auth.service_account_limit",
                "This tenant already has {limit} service accounts. Delete ones you no longer use first.",
            )
            .with_param("limit", MAX_PER_TENANT));
        }
        let now = Timestamp::now();
        let row = UserRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            // Không email (không ai đăng nhập hay nhận thư bằng nó), không mật khẩu: không đường đăng nhập nào mở được.
            email: String::new(),
            search_text: crate::user::search_text("", &name),
            name_folded: crate::user::name_folded(&name),
            name,
            password_hash: None,
            disabled_at: None,
            email_verified_at: None,
            created_at: now,
            updated_at: now,
            last_sign_in_at: None,
            locale: None,
            time_zone: None,
            realm: entity::realm_str(Realm::Staff).to_owned(),
            kind: SERVICE.to_owned(),
        };
        transaction.insert(row.clone()).exec().await?;
        let event =
            events::ServiceAccountCreated { after: crate::user::service_account_snapshot(&row) };
        let subject = events::user_subject(row.id);
        let actor = Actor::from(principal);
        self.users.outbox().record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %row.id, "service account created");
        Ok(User::from(row))
    }

    /// Đổi tên, khoá hay mở khoá tài khoản dịch vụ `id`. Như người dùng: chỉ người bao trùm mọi quyền của nó.
    /// `expected`: phiên bản (`updated_at`) đã đọc; khác thì 412.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: ServiceAccountChanges,
        expected: Option<Timestamp>,
    ) -> Result<User, Error> {
        principal.require(&SERVICE_ACCOUNTS_MANAGE)?;
        self.roles.require_own_branch(tenant, principal, id).await?;
        let account = find(tenant, id).await?;
        // Mở lại tài khoản đang khoá (như người dùng): người mở vừa xác nhận lại.
        if changes.disabled == Some(false) && !account.is_active() {
            principal.require_fresh(&SERVICE_ACCOUNTS_MANAGE)?;
        }
        self.roles.require_covers(tenant, principal, id).await?;
        let changes =
            UserChanges { name: changes.name, disabled: changes.disabled, ..Default::default() };
        // Cùng đường với người dùng: khoá tài khoản dịch vụ thu hồi mọi key của nó trong cùng transaction, event
        // `auth.service_account_updated`.
        self.users.update(tenant, self.roles.by(principal), id, changes, expected).await
    }

    /// Xoá hẳn tài khoản dịch vụ `id` cùng API key, role của nó. Chỉ người bao trùm mọi quyền của nó. `expected`: như
    /// [`update`](Self::update).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.require(&SERVICE_ACCOUNTS_MANAGE)?;
        self.roles.require_own_branch(tenant, principal, id).await?;
        find(tenant, id).await?;
        self.roles.require_covers(tenant, principal, id).await?;
        self.users.delete_account(tenant, self.roles.by(principal), id, SERVICE, expected).await
    }
}

/// Tài khoản dịch vụ `id` (đọc bản vừa commit: dẫn tới lần ghi, hay ngay sau khi tạo).
async fn find(tenant: &TenantContext, id: Uuid) -> Result<User, Error> {
    tenant
        .db()
        .read_latest()
        .find::<UserRow>()
        .filter(UserRow::ID.eq(id))
        .filter(UserRow::KIND.eq(SERVICE.to_owned()))
        .one()
        .await?
        .map(User::from)
        .ok_or_else(|| not_found(id))
}

/// Lỗi khi không có tài khoản dịch vụ `id` ở khách này (kể cả khi `id` là một người thật).
pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("auth.service_account_not_found", "There is no service account `{id}`.")
        .with_param("id", id)
}
