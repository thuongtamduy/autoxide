//! Role của tài khoản dịch vụ: không bao giờ giữ role `admin` (mọi permission) hay role đòi MFA (nó không có yếu tố thứ
//! hai nào, nên role đó không bao giờ có hiệu lực — và một tài khoản không người giữ mọi quyền là cửa hậu).
//! Role toàn quyền chỉ có role `admin` dựng sẵn (không tạo thêm, không đổi được cờ đó), nên chỉ cần chặn lúc gán.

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
    let refused = service_role_problems(transaction, user_id, wanted).await?;
    if refused.is_empty() { Ok(()) } else { Err(service_roles_refused(refused)) }
}

/// Lỗi của từng role trong `wanted` tài khoản dịch vụ `user_id` không giữ được; rỗng khi `user_id` là người thật.
pub(super) async fn service_role_problems(
    transaction: &TenantTx,
    user_id: Uuid,
    wanted: &[(String, Uuid)],
) -> Result<Vec<FieldError>, Error> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let service = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::KIND.eq(SERVICE.to_owned()))
        .exists()
        .await?;
    if !service {
        return Ok(Vec::new());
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
    Ok(wanted
        .iter()
        .filter(|(_, role)| refused.contains(role))
        .map(|(field, role)| {
            FieldError::new(
                field.clone(),
                "not_allowed",
                "a service account cannot hold role `{role_id}`: it has every permission or requires two-step sign-in",
            )
            .with_param("role_id", role)
        })
        .collect())
}

/// Lỗi gán membership (`wanted`: nút, role) cho `user_id`: role tài khoản dịch vụ không giữ được báo cùng các lỗi đầu
/// vào khác (`problems`), một lần. Không có thì trả lại `problems` cho `refuse_grants`.
pub(super) async fn with_service_roles(
    transaction: &TenantTx,
    user_id: Uuid,
    wanted: &[(Uuid, BTreeSet<Uuid>)],
    problems: Vec<FieldError>,
) -> Result<Vec<FieldError>, Error> {
    let named: Vec<(String, Uuid)> = wanted
        .iter()
        .enumerate()
        .flat_map(|(index, (_, roles))| {
            roles.iter().map(move |role| (format!("memberships[{index}].role_ids"), *role))
        })
        .collect();
    let refused = service_role_problems(transaction, user_id, &named).await?;
    if refused.is_empty() {
        return Ok(problems);
    }
    let (_, mut input): (Vec<_>, Vec<_>) =
        problems.into_iter().partition(|problem| problem.code == MORE_THAN_YOU_HAVE);
    Err(if input.is_empty() {
        service_roles_refused(refused)
    } else {
        input.extend(refused);
        Error::validation(input)
    })
}

/// 422 `auth.service_account_role_not_allowed` với các lỗi ô `fields`.
pub(super) fn service_roles_refused(fields: Vec<FieldError>) -> Error {
    let mut error = Error::new(
        autoxide_kernel::error::ErrorKind::Validation,
        "auth.service_account_role_not_allowed",
        "A service account cannot hold a role with every permission (`admin`) or a role that requires \
         two-step sign-in. Give it a role with only the permissions its job needs.",
    );
    for field in fields {
        error = error.with_field(field);
    }
    error
}

/// `Ok` khi không tài khoản dịch vụ nào giữ role `role_id` (ở nút nào, kể cả chỉ đủ điều kiện). Gọi khi sắp bật
/// `requires_mfa` cho role, trong transaction đã khoá role toàn quyền — cùng khoá mọi lần gán role phải lấy trước khi xét
/// role, nên không lần gán nào chen giữa lúc kiểm và lúc ghi.
pub(super) async fn refuse_mfa_role_of_service_accounts(
    transaction: &TenantTx,
    role_id: Uuid,
) -> Result<(), Error> {
    let services = transaction.sub(UserRow::ID).filter(UserRow::KIND.eq(SERVICE.to_owned()));
    let held = transaction
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ROLE_ID.eq(role_id))
        .filter(UserRoleRow::USER_ID.in_sub(services))
        .exists()
        .await?;
    if held {
        return Err(Error::conflict(
            "auth.role_held_by_service_account",
            "A service account holds role `{role_id}`, and service accounts never have two-step sign-in: requiring \
             it would silently take the role away from them. Remove the role from those service accounts first, \
             or make another role for people.",
        )
        .with_param("role_id", role_id));
    }
    Ok(())
}
