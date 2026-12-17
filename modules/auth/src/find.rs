//! Nguồn tìm xuyên phân hệ: nhân viên (không gồm tài khoản người dùng cuối) có email hay tên chứa mọi từ tìm ở
//! đầu một từ (cột `search_text`, tìm toàn văn của kernel, xếp theo mức khớp), cho người có `auth.users.read`; thiếu
//! `auth.read_personal` thì chỉ tìm theo tên (cột `name_folded`, chữ tìm cũng `fold`: không phân biệt hoa thường và dấu,
//! cùng kết quả trên hai database; quét, không qua chỉ mục: chỉ mục gồm cả email) và email đã che.

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::find::{FinderSource, Found};

use crate::permissions::USERS_READ;
use crate::user::USER_SEARCH;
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
        // thiếu `auth.read_personal` thì chỉ tìm theo tên (tìm theo email làm lộ email) và email đã che.
        let personal = principal.sees_personal(&crate::permissions::READ_PERSONAL)?;
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let read = tenant.db().read();
        let staff = read
            .find::<UserRow>()
            .filter(UserRow::REALM.eq(realm_str(autoxide_kernel::access::Realm::Staff).to_owned()));
        let rows = if personal {
            let page = PageRequest::first(u32::from(limit), Order::Desc);
            USER_SEARCH.page(staff, Some(query), &page).await?.data
        } else {
            // Chữ tìm chỉ có dấu ghép thì rỗng sau `fold`: không tìm (chuỗi rỗng khớp mọi dòng).
            let folded = crate::user::name_folded(query);
            if folded.is_empty() {
                return Ok(Vec::new());
            }
            staff
                .filter(UserRow::NAME_FOLDED.contains_verbatim(&folded))
                .order_desc(UserRow::ID)
                .limit(u64::from(limit))
                .all()
                .await?
        };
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
