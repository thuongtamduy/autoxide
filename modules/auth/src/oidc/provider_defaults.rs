//! Kiểm nút và role mặc định của nhà cung cấp đăng nhập (`ProviderService::check_defaults`).

use std::collections::BTreeSet;

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::db::{Executor, Handle, InTenant};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;

use super::provider::{Provider, ProviderService};

impl ProviderService {
    /// Nút và role mặc định cho tài khoản mới: role phải có, nút trong khách, người khai phải có
    /// mọi permission của role (không tự nâng quyền qua người đăng ký); người dùng cuối không có role.
    /// `latest`: `read_latest()` hay transaction ghi — kết quả quyết một lần ghi.
    pub(super) async fn check_defaults<H: Handle<Access = InTenant> + Executor>(
        &self,
        latest: &H,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Provider,
    ) -> Result<Vec<FieldError>, Error> {
        let Some(role) = row.default_role_id else {
            if row.default_org_id.is_some() {
                return Ok(vec![FieldError::new(
                    "default_role_id",
                    "required",
                    "is required together with `default_org_id`",
                )]);
            }
            return Ok(Vec::new());
        };
        if row.realm() == Realm::EndUser {
            return Ok(vec![FieldError::new(
                "default_role_id",
                "invalid",
                "end-user accounts have no roles; leave it out for `realm` `end_user`",
            )]);
        }
        let org = row
            .default_org_id
            .unwrap_or_else(|| autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid());
        let roles = BTreeSet::from([role]);
        let problems = crate::role::grant_problems(
            latest,
            tenant,
            &self.catalog,
            principal,
            "default_",
            org,
            &roles,
        )
        .await?;
        // Câu chung của `grant_problems` không nói cách làm tiếp với nhà cung cấp: thay bằng câu
        // chỉ đường. Tên ô (`default_role_ids`) giữ nguyên — đã có trong bản phát hành.
        let mut checked = Vec::with_capacity(problems.len());
        for problem in problems {
            if problem.code != crate::role::MORE_THAN_YOU_HAVE {
                checked.push(problem);
                continue;
            }
            // Giữ mọi tham số của lỗi gốc (`role`, `role_id`, `org_id` — `refuse_grants` đọc hai cái sau).
            let mut field = FieldError::new(
                problem.field.clone(),
                crate::role::MORE_THAN_YOU_HAVE,
                "role `{role}` has permissions you do not have, or has them more widely than you \
                 do; ask someone who can give this role to save the provider, or remove the \
                 default role",
            );
            for (key, value) in problem.params() {
                field = field.with_param(key.to_owned(), value);
            }
            checked.push(field);
        }
        Ok(checked)
    }
}
