//! Tài khoản người dùng: bảng `auth_user` và service làm việc với nó.

pub(crate) mod entity;
pub(crate) use entity::realm_of;
mod service;
pub(crate) use service::labels;

pub(crate) use service::lock_row_in;
#[cfg(test)]
pub(crate) use service::revoke_pending_in;
pub(crate) use service::{AccountFacts, UserStatus};
pub(crate) use service::{NewUser, PreparedUser, display_name};
pub(crate) use service::{
    PasswordOwner, PasswordWrite, USER_SEARCH, UserAdmin, UserChanges, UserService,
    check_email_field, check_name, end_user_not_found, invalid_credentials, name_folded,
    not_a_person, search_text, service_account_snapshot, user_disabled, user_not_found,
    wrong_password,
};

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

    /// Đánh dấu email của tài khoản `id` đã xác minh.
    pub async fn verify_email(tenant: &TenantContext, id: Uuid) {
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<UserRow>()
            .set(UserRow::EMAIL_VERIFIED_AT, Some(Timestamp::now()))
            .filter(UserRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        crate::pending_registration::clear_pending_in(&transaction, id).await.unwrap();
        transaction.commit().await.unwrap();
    }
}
