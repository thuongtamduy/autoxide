//! Bản cài `PermissionHolders` của kernel mà module công bố: ai giữ một permission ở một nút (luật ở
//! `role::service::holders`; ở đây chỉ ghép rào quyền của khách), và ai là thành viên của một nút ([`members`]).

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, Page, PageRequest};
use autoxide_kernel::tenancy::{OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::{
    Holder, HolderKind, HolderQuery, MemberQuery, PermissionHolders,
};
use autoxide_kernel::unstable::tenancy::ensure_serving;

use crate::guardrail::GuardrailService;
use crate::role::RoleService;
use crate::role::entity::UserRoleRow;
use crate::user::entity::{SERVICE, UserRow};

pub(crate) struct Holders {
    pub roles: Arc<RoleService>,
    /// Rào quyền tối đa khách cấp trên đặt: permission ngoài rào không ai giữ.
    pub guardrails: Arc<GuardrailService>,
}

#[autoxide_kernel::async_trait]
impl PermissionHolders for Holders {
    async fn holders(
        &self,
        tenant: &TenantContext,
        query: &HolderQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        let allowed = self.guardrails.allowed(tenant.id()).await?;
        crate::role::holders(tenant, self.roles.catalog(), allowed.as_deref(), query, page).await
    }

    async fn members(
        &self,
        tenant: &TenantContext,
        query: &MemberQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        members(tenant, query, page).await
    }
}

/// Một trang thành viên của `query.unit` (hợp đồng ở `MemberQuery` của kernel): tài khoản có ít nhất một membership
/// (dòng `auth_user_role`, role nào cũng được, kể cả role chờ MFA / đủ điều kiện chưa kích hoạt) ở chính nút — hay ở
/// một nút trong nhánh khi `below`. Thành viên là "được xếp vào nút", không phải "có quyền gì ở nút": quyền kế thừa từ
/// nút cha không làm ai thành thành viên.
///
/// Hai câu: kiểm nút thuộc khách (bảng closure), rồi MỘT câu trang trên `auth_user` theo id, lọc bằng câu con tương
/// quan `EXISTS (SELECT … FROM auth_user_role WHERE tenant_id = … AND user_id = auth_user.id AND org_id …)`; thêm câu
/// đếm khi bên gọi xin `total`. Số đo (30k / 100k tài khoản ở gốc, hai database): `docs/DECISIONS.md`.
pub(crate) async fn members(
    tenant: &TenantContext,
    query: &MemberQuery,
    page: &PageRequest,
) -> Result<Page<Holder>, Error> {
    // Khách tạm khoá / bảo trì: lỗi như một request tới khách đó, không phải "không ai".
    ensure_serving(tenant)?;
    // Bản vừa commit: người vừa bị khoá, vừa rời nút không được liệt kê.
    let read = tenant.db().read_latest();
    let root = root_of(tenant.id());
    let unit = query.unit;
    // Nút không thuộc khách (kể cả nút của khách khác): 404 `org_not_found`, không phải "không ai".
    OrgTree::ensure_exists(&read, tenant.id(), unit).await?;
    // Nút không phải gốc đã có dòng closure của chính nó (vừa kiểm ở trên), nên "cả nhánh" chỉ cần câu con closure —
    // không `OR` với "chính nút": `OR` làm Postgres bỏ index theo nút. Gốc thì có thể chưa có dòng closure (khách chưa
    // dựng cây) và membership ở gốc có thể ghi `org_id` NULL.
    let at = if unit != root {
        if query.below {
            // Nút dưới theo bảng closure của chính khách này (điều kiện mang `tenant`).
            Cond::all().with(OrgTree::subtree(tenant, &[unit], UserRoleRow::ORG_ID))
        } else {
            Cond::all().with(UserRoleRow::ORG_ID.eq(Some(unit.as_uuid())))
        }
    } else {
        let mut at = Cond::any()
            .with(UserRoleRow::ORG_ID.is_null())
            .with(UserRoleRow::ORG_ID.eq(Some(unit.as_uuid())));
        if query.below {
            at = at.with(OrgTree::subtree(tenant, &[unit], UserRoleRow::ORG_ID));
        }
        at
    };
    // Câu con chặn thêm theo cursor (dư về nghĩa: câu ngoài đã lọc `id` theo cursor): Postgres ghép hai bảng theo
    // thứ tự `user_id` và nhờ đó bắt đầu quét membership từ cursor thay vì từ đầu. Trang có cursor không bao giờ đếm
    // `total` (`PageRequest::wants_total`), nên câu đếm không bị chặn theo. `at` ở gốc là nhóm OR: bọc trong nhóm AND
    // trước khi thêm điều kiện.
    let mut at = Cond::all().with(at);
    if let Some(cursor) = page.cursor() {
        at = at.with(match page.order() {
            Order::Asc => UserRoleRow::USER_ID.gt(cursor),
            Order::Desc => UserRoleRow::USER_ID.lt(cursor),
        });
    }
    let memberships = read.sub(UserRoleRow::USER_ID).filter(at);
    let mut find = read
        .find::<UserRow>()
        .filter(UserRow::DISABLED_AT.is_null())
        // Như `realm_of`: giá trị khác `end_user` là nhân sự.
        .filter(UserRow::REALM.ne("end_user".to_owned()))
        // `EXISTS` tương quan, không `IN`: ở gốc câu con khớp gần như mọi tài khoản, và SQLite dựng lại cả kết quả của
        // `IN` cho mỗi trang (trang càng sau càng chậm); `EXISTS` chỉ tra từng dòng của trang qua index
        // `(tenant_id, user_id, …)`.
        .filter(UserRow::ID.exists_in(memberships, UserRoleRow::USER_ID));
    if !query.service_accounts {
        find = find.filter(UserRow::KIND.ne(SERVICE.to_owned()));
    }
    let found = find.page(UserRow::ID, page).await?;
    Ok(found.map(|row| {
        let kind = if row.kind == SERVICE { HolderKind::Service } else { HolderKind::Person };
        Holder::new(row.id, kind)
    }))
}
