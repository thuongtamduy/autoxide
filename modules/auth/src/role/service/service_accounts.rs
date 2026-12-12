//! Role của tài khoản dịch vụ: không bao giờ giữ role `admin` (mọi permission) hay role đòi MFA (nó không có yếu tố thứ
//! hai nào, nên role đó không bao giờ có hiệu lực — và một tài khoản không người giữ mọi quyền là cửa hậu).

use std::collections::BTreeSet;

use super::*;
use crate::user::entity::SERVICE;

/// `Ok` khi `user_id` là người thật, hay mọi role trong `wanted` (ô lỗi, role) tài khoản dịch vụ giữ được. Không thì
/// 422 `auth.service_account_role_not_allowed`, mỗi role bị từ chối một lỗi ở ô của nó. Đọc trong `transaction` đã khoá
/// dòng người dùng và các role toàn quyền.
pub(super) async fn require_service_roles(
    transaction: &TenantTx,
    user_id: Uuid,
    wanted: &[(String, Uuid)],
) -> Result<(), Error> {
    if wanted.is_empty() {
        return Ok(());
    }
    let service = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::KIND.eq(SERVICE.to_owned()))
        .exists()
        .await?;
    if !service {
        return Ok(());
    }
    let refused: BTreeSet<Uuid> = transaction
        .find::<RoleRow>()
        .filter(RoleRow::ID.is_in(wanted.iter().map(|(_, role)| *role)))
        .filter(
            Cond::any()
                .with(RoleRow::ALL_PERMISSIONS.eq(true))
                .with(RoleRow::REQUIRES_MFA.eq(true)),
        )
        .all()
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    let mut error = Error::new(
        autoxide_kernel::error::ErrorKind::Validation,
        "auth.service_account_role_not_allowed",
        "A service account cannot hold a role with every permission (`admin`) or a role that requires \
         two-step sign-in. Give it a role with only the permissions its job needs.",
    );
    let mut any = false;
    for (field, role) in wanted.iter().filter(|(_, role)| refused.contains(role)) {
        any = true;
        error = error.with_field(
            FieldError::new(
                field.clone(),
                "not_allowed",
                "a service account cannot hold role `{role_id}`: it has every permission or requires two-step sign-in",
            )
            .with_param("role_id", role),
        );
    }
    if any { Err(error) } else { Ok(()) }
}
