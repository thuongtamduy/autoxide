//! Nguồn tìm xuyên phân hệ (bước 51 P3): nhân viên (không gồm tài khoản người mua) có email hay tên
//! chứa từ tìm (cột `search_text`, không dấu), cho người có `auth.users.read`.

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
        _: &Principal,
        _: OrgTarget,
        query: &str,
        limit: u16,
    ) -> Result<Vec<Found>, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::REALM.eq(realm_str(autoxide_kernel::access::Realm::Staff).to_owned()))
            .filter(UserRow::SEARCH_TEXT.contains(&autoxide_kernel::search::fold(query)))
            .order_desc(UserRow::ID)
            .limit(u64::from(limit))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                Found::new(row.id.to_string(), row.name, "organization.access").subtitle(row.email)
            })
            .collect())
    }
}
