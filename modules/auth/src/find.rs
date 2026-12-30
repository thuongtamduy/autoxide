//! Nguồn tìm xuyên phân hệ: nhân viên (không gồm tài khoản người dùng cuối) có email hay tên chứa mọi từ tìm ở
//! đầu một từ (cột `search_text`, tìm toàn văn của kernel, xếp theo mức khớp), cho người có `auth.users.read`; thiếu
//! `auth.read_personal` thì chỉ tìm theo tên (cột `name_folded`, chữ tìm cũng `fold`: không phân biệt hoa thường và dấu,
//! cùng kết quả trên hai database; quét, không qua chỉ mục: chỉ mục gồm cả email) và email đã che.

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::CallerScope;

use crate::permissions::USERS_READ;
use crate::user::USER_SEARCH;
use crate::user::entity::{PERSON, UserRow, realm_str};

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
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let (principal, text) = (scope.principal(), query.text.as_str());
        // thiếu `auth.read_personal` thì chỉ tìm theo tên (tìm theo email làm lộ email) và email đã che.
        let personal = principal.sees_personal(&crate::permissions::READ_PERSONAL)?;
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let read = scope.tenant().db().read();
        let staff = read
            .find::<UserRow>()
            .filter(UserRow::REALM.eq(realm_str(autoxide_kernel::access::Realm::Staff).to_owned()))
            // Cùng tập với `GET /api/v1/auth/users`, kể cả với key gắn đơn vị.
            .filter(UserRow::KIND.eq(PERSON.to_owned()))
            .filter(crate::role::visible_accounts(&read, scope.tenant(), principal, UserRow::ID));
        let rows = if personal {
            let page = PageRequest::first(u32::from(query.limit), Order::Desc);
            USER_SEARCH.page(staff, Some(text), &page).await?.data
        } else {
            // Chữ tìm chỉ có dấu ghép thì rỗng sau `fold`: không tìm (chuỗi rỗng khớp mọi dòng).
            let folded = crate::user::name_folded(text);
            if folded.is_empty() {
                return Ok(Vec::new());
            }
            staff
                .filter(UserRow::NAME_FOLDED.contains_verbatim(&folded))
                .order_desc(UserRow::ID)
                .limit(u64::from(query.limit))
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
                Found::new(row.id, row.name).subtitle(email).screen("organization.access")
            })
            .collect())
    }
}
