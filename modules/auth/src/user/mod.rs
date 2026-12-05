//! Tài khoản người dùng: bảng `auth_user` và service làm việc với nó.

pub(crate) mod entity;
pub(crate) use entity::realm_of;
mod service;

pub(crate) use service::{AccountFacts, UserStatus};
pub(crate) use service::{NewUser, PreparedUser, display_name};
pub(crate) use service::{
    PasswordWrite, UserChanges, UserService, check_email_field, email_taken, invalid_credentials,
    search_text, user_disabled, user_not_found,
};
pub(crate) use service::{lock_row_in, revoke_durable_grants_in};

#[cfg(test)]
pub(crate) mod entity_for_tests {
    //! Thao tác thẳng trên bảng cho test của phần khác trong module.
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    use super::entity::UserRow;

    /// Khoá tài khoản `id`.
    pub async fn disable(tenant: &TenantContext, id: Uuid) {
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<UserRow>()
            .set(UserRow::DISABLED_AT, Some(Timestamp::now()))
            .filter(UserRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }
}
