//! Bản cài `PermissionHolders` của kernel mà module công bố: ai giữ một permission ở một nút (luật ở
//! `role::service::holders`; ở đây chỉ ghép rào quyền của khách), và ai là thành viên của một nút ([`members`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::{
    Holder, HolderKind, HolderQuery, MemberQuery, PermissionHolders, Reach, ReachQuery,
};
use autoxide_kernel::unstable::tenancy::ensure_serving;
use uuid::Uuid;

use crate::guardrail::GuardrailService;
use crate::role::entity::UserRoleRow;
use crate::role::{Chains, RoleService};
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
        let all_staff = self.roles.mfa_policy().all_staff(tenant).await?;
        crate::role::holders(
            tenant,
            self.roles.catalog(),
            allowed.as_deref(),
            query,
            page,
            all_staff,
        )
        .await
    }

    async fn members(
        &self,
        tenant: &TenantContext,
        query: &MemberQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        members(tenant, query, page).await
    }

    async fn reach(
        &self,
        tenant: &TenantContext,
        query: &ReachQuery,
        page: &PageRequest,
    ) -> Result<Page<Reach>, Error> {
        let Some(permission) = query.permission else {
            return member_reach(tenant, query, page).await;
        };
        let allowed = self.guardrails.allowed(tenant.id()).await?;
        let all_staff = self.roles.mfa_policy().all_staff(tenant).await?;
        let catalog = self.roles.catalog();
        crate::role::reach(tenant, catalog, allowed.as_deref(), permission, query, page, all_staff)
            .await
    }
}

/// Nút không phải gốc có từ chừng này membership khớp trở lên: câu trang dùng `EXISTS` tương quan thay vì `IN` (số đo ở
/// `docs/DECISIONS.md`).
const MANY: u64 = 1000;

/// Membership ở một trong `units` — hay ở một nút trong nhánh của chúng khi `below`.
///
/// Nút không phải gốc đã có dòng closure của chính nó (`Chains::of_asked` đã kiểm), nên "cả nhánh" chỉ cần câu con closure —
/// không `OR` với "chính nút": `OR` làm Postgres bỏ index theo nút. Gốc thì có thể chưa có dòng closure (khách chưa dựng
/// cây) và membership ở gốc có thể ghi `org_id` NULL.
fn placed_at(tenant: &TenantContext, units: &[OrgId], below: bool) -> Cond<UserRoleRow> {
    let in_units = || UserRoleRow::ORG_ID.is_in(units.iter().map(|unit| Some(unit.as_uuid())));
    // Nút dưới theo bảng closure của chính khách này (điều kiện mang `tenant`).
    let in_branches = || OrgTree::subtree(tenant, units, UserRoleRow::ORG_ID);
    if units.contains(&root_of(tenant.id())) {
        let at = Cond::any().with(UserRoleRow::ORG_ID.is_null()).with(in_units());
        if below { at.with(in_branches()) } else { at }
    } else if below {
        Cond::all().with(in_branches())
    } else {
        Cond::all().with(in_units())
    }
}

/// Một trang người là thành viên của ít nhất một nút của `query`, kèm các nút đó: trang của [`members_at`], rồi
/// membership của đúng người trong trang (và chuỗi nút cha của chúng khi `below`). Số câu cố định.
async fn member_reach(
    tenant: &TenantContext,
    query: &ReachQuery,
    page: &PageRequest,
) -> Result<Page<Reach>, Error> {
    let found = members_at(tenant, &query.units, query.below, false, page).await?;
    if found.data.is_empty() {
        return Ok(found.map(|person| Reach::new(person.user_id, Vec::new())));
    }
    let read = tenant.db().read_latest();
    let root = root_of(tenant.id());
    let mut places: HashMap<Uuid, HashSet<OrgId>> = HashMap::new();
    for row in read
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.is_in(found.data.iter().map(|person| person.user_id)))
        .filter(placed_at(tenant, &query.units, query.below))
        .all()
        .await?
    {
        let at = row.org_id.map_or(root, OrgId::from_uuid);
        places.entry(row.user_id).or_default().insert(at);
    }
    let above = if query.below {
        let all: HashSet<OrgId> = places.values().flatten().copied().collect();
        Some(Chains::read(&read, tenant.id(), &all.into_iter().collect::<Vec<_>>()).await?)
    } else {
        None
    };
    Ok(found.map(|person| {
        let at = places.remove(&person.user_id).unwrap_or_default();
        let reached = query.units.iter().copied().filter(|unit| {
            at.contains(unit)
                || above.as_ref().is_some_and(|above| at.iter().any(|at| above.covers(*unit, *at)))
        });
        Reach::new(person.user_id, reached.collect())
    }))
}

/// Một trang thành viên của `query.unit` (hợp đồng ở `MemberQuery` của kernel): tài khoản có ít nhất một membership
/// (dòng `auth_user_role`, role nào cũng được, kể cả role chờ MFA / đủ điều kiện chưa kích hoạt) ở chính nút — hay ở
/// một nút trong nhánh khi `below`. Thành viên là "được xếp vào nút", không phải "có quyền gì ở nút": quyền kế thừa từ
/// nút cha không làm ai thành thành viên.
///
/// Hai hay ba câu: kiểm nút thuộc khách (bảng closure), dò cỡ tập membership của nút không phải gốc (tối đa [`MANY`]
/// dòng), rồi MỘT câu trang trên `auth_user` theo id, lọc bằng câu con membership — `IN` khi tập nhỏ, `EXISTS` tương
/// quan ở gốc và khi tập lớn; thêm câu đếm khi bên gọi xin `total`. Số đo (nút nhỏ, 30k / 100k tài khoản ở gốc, hai database): `docs/DECISIONS.md`.
pub(crate) async fn members(
    tenant: &TenantContext,
    query: &MemberQuery,
    page: &PageRequest,
) -> Result<Page<Holder>, Error> {
    members_at(tenant, &[query.unit], query.below, query.service_accounts, page).await
}

/// Như [`members`], của ít nhất một trong `units`.
async fn members_at(
    tenant: &TenantContext,
    units: &[OrgId],
    below: bool,
    service_accounts: bool,
    page: &PageRequest,
) -> Result<Page<Holder>, Error> {
    // Khách tạm khoá / bảo trì: lỗi như một request tới khách đó, không phải "không ai".
    ensure_serving(tenant)?;
    // Bản vừa commit: người vừa bị khoá, vừa rời nút không được liệt kê.
    let read = tenant.db().read_latest();
    let root = root_of(tenant.id());
    // Nút không thuộc khách (kể cả nút của khách khác): 404 `org_not_found`, không phải "không ai".
    Chains::of_asked(&read, tenant.id(), units).await?;
    let at = placed_at(tenant, units, below);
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
    // `IN` hay `EXISTS` tương quan:
    // - `IN` đọc tập membership khớp rồi tra từng tài khoản: rẻ khi tập nhỏ, nhưng SQLite dựng lại cả tập cho MỖI trang
    //   (quét hết một tập lớn theo trang thành bậc hai).
    // - `EXISTS` đi qua tài khoản của khách theo id từ cursor, tra membership của từng người qua index
    //   `(tenant_id, user_id, …)`: cả lượt quét hết mọi trang chỉ đi qua mỗi tài khoản một lần, nhưng một nút ít người
    //   thì một trang đã phải đi qua gần cả khách.
    // Gốc (gần như mọi tài khoản là thành viên) luôn `EXISTS`; nút khác dò cỡ tập còn lại (tối đa `MANY` dòng, chỉ đọc
    // index) — chỉ nút đông mới `EXISTS`.
    let many = units.contains(&root)
        || read
            .find::<UserRoleRow>()
            .filter(at.clone())
            .limit(MANY)
            .select((UserRoleRow::USER_ID,))
            .all()
            .await?
            .len() as u64
            >= MANY;
    let memberships = read.sub(UserRoleRow::USER_ID).filter(at);
    let member = if many {
        UserRow::ID.exists_in(memberships, UserRoleRow::USER_ID)
    } else {
        UserRow::ID.in_sub(memberships)
    };
    let mut find = read
        .find::<UserRow>()
        .filter(UserRow::DISABLED_AT.is_null())
        // Như `realm_of`: giá trị khác `end_user` là nhân sự.
        .filter(UserRow::REALM.ne("end_user".to_owned()))
        .filter(member);
    if !service_accounts {
        find = find.filter(UserRow::KIND.ne(SERVICE.to_owned()));
    }
    let found = find.page(UserRow::ID, page).await?;
    Ok(found.map(|row| {
        let kind = if row.kind == SERVICE { HolderKind::Service } else { HolderKind::Person };
        Holder::new(row.id, kind)
    }))
}
