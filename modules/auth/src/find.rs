//! Nguồn tìm xuyên phân hệ (bước 51 P3): nhân viên (không gồm tài khoản người dùng cuối) có email hay tên
//! chứa từ tìm (cột `search_text`, không dấu), cho người có `auth.users.read`; thiếu `auth.read_personal` thì chỉ tìm
//! theo tên và email đã che (bước 54 P8).

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::find::{FinderSource, Found};

use crate::permissions::USERS_READ;
use crate::user::entity::{UserRow, realm_str};

pub(crate) struct Users;

#[autoxide_kernel::async_trait]
impl FinderSource for Users {
    fn kind(&self) -> &'static str {
        "auth.user"
    }

    fn permission(&self) -> Permission {
        USERS_READ
    }

    async fn find(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        query: &str,
        limit: u16,
    ) -> Result<Vec<Found>, Error> {
        // Bước 54 P8: thiếu `auth.read_personal` thì chỉ tìm theo tên (tìm theo email làm lộ email) và email đã che.
        let personal = principal.sees_personal(&crate::permissions::READ_PERSONAL)?;
        let matching = if personal {
            UserRow::SEARCH_TEXT.contains(&autoxide_kernel::unstable::search::fold(query))
        } else {
            UserRow::NAME.contains(query)
        };
        let rows = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::REALM.eq(realm_str(autoxide_kernel::access::Realm::Staff).to_owned()))
            .filter(matching)
            .order_desc(UserRow::ID)
            .limit(u64::from(limit))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let own = row.id == principal.user_id();
                let email = if personal || own {
                    row.email
                } else {
                    autoxide_kernel::privacy::mask_email(&row.email)
                };
                Found::new(row.id.to_string(), row.name, "organization.access").subtitle(email)
            })
            .collect())
    }
}
