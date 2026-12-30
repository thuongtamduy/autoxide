//! Nhãn đọc được của tài khoản cho người duyệt một yêu cầu (`RecordLabels` của kernel): trường `user_id` / `user_ids`
//! của lệnh chờ duyệt hiện tên (kèm email khi người đọc được thấy dữ liệu cá nhân) thay vì chỉ UUID.
//!
//! Chỉ cho người được xem tài khoản đó qua REST: nhân sự với `auth.users.read`, người dùng cuối với
//! `auth.end_users.read`, tài khoản dịch vụ với `auth.service_accounts.read` — cùng luật với `GET /users`,
//! `GET /end-users`, `GET /service-accounts`, kể cả với key gắn đơn vị; chỉ dòng của đúng khách (`tenant.db()`). Email
//! như `GET /users`: đầy đủ với `auth.read_personal` (hay chính chủ), không thì không hiện. Trong repo, `user_id` ở mọi
//! module là id tài khoản của `auth`; id không phải tài khoản (hay người đọc không được thấy) thì vắng, không lỗi.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::RecordLabels;
use uuid::Uuid;

use crate::permissions::{END_USERS_READ, READ_PERSONAL, SERVICE_ACCOUNTS_READ, USERS_READ};
use crate::user::entity::{self, UserRow};

/// Trường mang id tài khoản.
pub(crate) const USER_FIELDS: &[&str] = &["user_id", "user_ids"];

pub(crate) struct UserLabels;

#[autoxide_kernel::async_trait]
impl RecordLabels for UserLabels {
    async fn labels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error> {
        let (staff, end_users, services) = (
            principal.has(&USERS_READ),
            principal.has(&END_USERS_READ),
            principal.has(&SERVICE_ACCOUNTS_READ),
        );
        if ids.is_empty() || !(staff || end_users || services) {
            return Ok(HashMap::new());
        }
        // Có quyền mà phiên cần xác nhận lại: chỉ hiện tên (nhãn không phải chỗ đòi step-up).
        let personal = principal.sees_personal(&READ_PERSONAL).unwrap_or(false);
        let read = tenant.db().read();
        let rows: Vec<(Uuid, String, String, String, String)> = read
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(ids.to_vec()))
            // Agent tự nêu `user_id` bất kỳ trong lệnh xin duyệt rồi đọc nhãn: key gắn đơn vị không được biết tên người ngoài
            // nhánh, kể cả ID đó có thật hay không.
            .filter(crate::role::visible_accounts(&read, tenant, principal, UserRow::ID))
            .select((UserRow::ID, UserRow::NAME, UserRow::EMAIL, UserRow::REALM, UserRow::KIND))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .filter(|(_, _, _, realm, kind)| match (realm.as_str(), kind.as_str()) {
                (_, entity::SERVICE) => services,
                ("end_user", _) => end_users,
                _ => staff,
            })
            .map(|(id, name, email, _, kind)| {
                let shown = kind != entity::SERVICE && (personal || id == principal.user_id());
                (id, if shown { format!("{name} <{email}>") } else { name })
            })
            .collect())
    }
}
