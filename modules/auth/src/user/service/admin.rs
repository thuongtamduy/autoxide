//! Việc quản trị viên làm trên tài khoản NGƯỜI KHÁC (đổi tên, khoá / mở, xoá, đặt mật khẩu đầu, đăng xuất mọi nơi; người
//! dùng cuối: đổi tên, khoá / mở, xoá). Mọi chốt phân quyền của các việc này ở đây — permission, "không tác động lên người
//! quyền cao hơn" (`require_covers`), xác nhận lại (step-up) — để REST và tool MCP gọi cùng một hàm, không chép tay chốt ở
//! hai nơi (luật kiến trúc 5 và 8).

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::PERSON;
use super::{UserChanges, UserService, not_a_person};
use crate::api::User;
use crate::permissions::{END_USERS_MANAGE, READ_PERSONAL, USERS_MANAGE};
use crate::role::RoleService;
use crate::session::SessionService;

/// Ba service một việc quản trị cần, mượn (`&`) từ trạng thái của module: struct này chỉ sống trong một request,
/// không giữ gì riêng.
pub(crate) struct UserAdmin<'a> {
    users: &'a UserService,
    roles: &'a RoleService,
    sessions: &'a SessionService,
}

impl<'a> UserAdmin<'a> {
    pub(crate) fn new(
        users: &'a UserService,
        roles: &'a RoleService,
        sessions: &'a SessionService,
    ) -> Self {
        UserAdmin { users, roles, sessions }
    }

    /// Đổi tên và/hoặc khoá, mở tài khoản nhân sự `id` (`PATCH /users/{id}`, tool `update_user`). Mở lại tài khoản
    /// đang khoá đòi xác nhận lại. `expected`: phiên bản (`updated_at`) người gọi đã đọc.
    pub(crate) async fn update_staff(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: UserChanges,
        expected: Option<Timestamp>,
    ) -> Result<User, Error> {
        principal.require(&USERS_MANAGE)?;
        self.roles.require_own_branch(tenant, principal, id).await?;
        self.require_person(tenant, id).await?;
        self.roles.require_covers(tenant, principal, id).await?;
        self.require_fresh_to_enable(tenant, principal, &USERS_MANAGE, id, changes.disabled)
            .await?;
        require_personal_ready(principal, id)?;
        self.users.update(tenant, Actor::from(principal), id, changes, expected).await
    }

    /// Xoá hẳn tài khoản nhân sự `id` (`DELETE /users/{id}`, tool `delete_user`). Đòi xác nhận lại như đặt mật khẩu
    /// đầu, gỡ MFA: phiên cũ bị lấy cắp không được xoá tài khoản người khác. `expected`: phiên bản (`updated_at`) người gọi
    /// đã đọc.
    pub(crate) async fn delete_staff(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.require(&USERS_MANAGE)?;
        self.roles.require_own_branch(tenant, principal, id).await?;
        self.require_person(tenant, id).await?;
        principal.require_fresh(&USERS_MANAGE)?;
        self.roles.require_covers(tenant, principal, id).await?;
        self.users.delete_account(tenant, Actor::from(principal), id, PERSON, expected).await
    }

    /// Đặt mật khẩu đầu cho tài khoản nhân sự `id` chưa có mật khẩu (`PUT /users/{id}/password`).
    pub(crate) async fn set_initial_password(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        password: String,
    ) -> Result<(), Error> {
        principal.require(&USERS_MANAGE)?;
        self.roles.require_own_branch(tenant, principal, id).await?;
        self.require_person(tenant, id).await?;
        // Đặt mật khẩu đầu cho tài khoản người khác là mở cho mình một cửa vào tài khoản đó (có thể là quản trị viên
        // chỉ đăng nhập bằng OIDC): phiên vừa xác nhận lại (step-up), như trao quyền.
        principal.require_fresh(&USERS_MANAGE)?;
        self.roles.require_covers(tenant, principal, id).await?;
        self.users.set_initial_password(tenant, Actor::from(principal), id, password).await
    }

    /// Kết thúc mọi phiên của nhân sự `id` (`DELETE /users/{id}/sessions`, tool `end_user_sessions`); trả số phiên.
    pub(crate) async fn end_sessions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<u64, Error> {
        principal.require(&USERS_MANAGE)?;
        // `require_covers` trả `auth.user_not_found` khi `id` không phải nhân sự của khách.
        self.roles.require_covers(tenant, principal, id).await?;
        self.sessions.revoke_sessions(tenant, Actor::from(principal), id, None).await
    }

    /// Đổi tên và/hoặc khoá, mở tài khoản người dùng cuối `id` (`PATCH /end-users/{id}`, tool `update_end_user`).
    /// Mở lại tài khoản đang khoá đòi xác nhận lại, như với nhân sự.
    pub(crate) async fn update_end_user(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: UserChanges,
        expected: Option<Timestamp>,
    ) -> Result<User, Error> {
        // Người dùng cuối là của cả khách: key gắn đơn vị không đổi, khoá hay mở được họ.
        crate::role::require_whole_tenant(principal, &END_USERS_MANAGE)?;
        self.require_end_user(tenant, id).await?;
        self.require_fresh_to_enable(tenant, principal, &END_USERS_MANAGE, id, changes.disabled)
            .await?;
        require_personal_ready(principal, id)?;
        self.users.update(tenant, Actor::from(principal), id, changes, expected).await
    }

    /// Xoá hẳn tài khoản người dùng cuối `id` (`DELETE /end-users/{id}`, tool `delete_end_user`): họ yêu cầu xoá dữ liệu
    /// bằng giấy hay trực tiếp. Cùng đường với tự xoá (event cho mọi module); đòi xác nhận lại như xoá nhân sự.
    pub(crate) async fn delete_end_user(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        // Người dùng cuối là của cả khách, không thuộc nút nào; xoá không hoàn tác được, nên quyền chỉ ở một nhánh không đủ.
        principal.require_at_root(&END_USERS_MANAGE)?;
        self.require_end_user(tenant, id).await?;
        principal.require_fresh(&END_USERS_MANAGE)?;
        let actor = Actor::from(principal);
        let deleted = self.users.delete_account(tenant, actor, id, PERSON, expected).await;
        // Vừa bị người khác (hay chính họ) xoá sau bước kiểm trên: cùng mã lỗi như không có từ đầu.
        deleted.map_err(|error| match error.code() {
            "auth.user_not_found" => end_user_not_found(id),
            _ => error,
        })
    }

    /// `auth.end_user_not_found` khi `id` không phải người dùng cuối của khách (nhân sự: quản lý ở `/users`).
    async fn require_end_user(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let found = self.users.get_latest(tenant, id).await?;
        if found.is_some_and(|user| user.realm == Realm::EndUser) {
            Ok(())
        } else {
            Err(end_user_not_found(id))
        }
    }

    /// `Ok` khi `id` không phải tài khoản dịch vụ (người thật, hay không có — bước sau báo 404 như thường); tài khoản
    /// dịch vụ: `auth.not_a_person`. Gọi TRƯỚC khi so quyền.
    async fn require_person(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        match self.users.get_latest(tenant, id).await? {
            Some(user) if user.service_account => Err(not_a_person(id)),
            _ => Ok(()),
        }
    }

    /// Mở lại tài khoản đang bị khoá (`disabled: false`) là trả cửa vào cho ai giữ credential của nó (có thể là quản
    /// trị viên đã nghỉ): người mở vừa xác nhận lại (step-up) với `permission`. Khoá, đổi tên, hay gửi lại `false` cho
    /// tài khoản đang mở thì không đòi. Đọc bản vừa commit: quyết định dẫn tới một lần ghi.
    async fn require_fresh_to_enable(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
        id: Uuid,
        disabled: Option<bool>,
    ) -> Result<(), Error> {
        if disabled == Some(false)
            && self.users.get_latest(tenant, id).await?.is_some_and(|user| !user.is_active())
        {
            principal.require_fresh(permission)?;
        }
        Ok(())
    }
}

/// Câu trả lời sau khi ghi hiện email của người khác khi người gọi có `auth.read_personal`; phiên cần xác nhận lại để
/// thấy thì báo TRƯỚC khi ghi — sau commit mới báo thì client gọi lại sẽ ghi hai lần.
fn require_personal_ready(principal: &Principal, id: Uuid) -> Result<(), Error> {
    if id != principal.user_id() {
        principal.sees_personal(&READ_PERSONAL)?;
    }
    Ok(())
}

pub(crate) fn end_user_not_found(id: Uuid) -> Error {
    Error::not_found("auth.end_user_not_found", "There is no end-user account `{id}`.")
        .with_param("id", id)
}
