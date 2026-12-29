//! Luật ánh xạ nhóm SCIM → role ở nút (quản trị, envelope chung của Autoxide) và nguồn việc "nhóm
//! chưa có luật". Người tạo luật phải gán được role đó ở nút đó (cùng kiểm như gán membership:
//! nút trong phạm vi, có mọi permission của role, `admin` chỉ ở gốc) — luật là cách gán role cho
//! mọi người trong nhóm, nên không được dùng để tự nâng quyền. Bỏ luật cũng vậy: chỉ người cấp được
//! role đó ở nút đó mới bỏ được.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{
    Cond, Find, Handle, InTenant, Queries as _, TenantKey, is_unique_violation,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use uuid::Uuid;

use super::ScimService;
use super::entity::{ScimGroupRow, ScimMappingRow, ScimMemberRow};
use super::group_sync::SyncReport;
use super::groups::group_subject;
use crate::events;
use crate::permissions::SCIM_MANAGE;

/// Một luật ánh xạ.
pub(crate) type GroupMapping = ScimMappingRow;

/// Một nhóm SCIM cho trang quản trị: số thành viên và số luật.
pub(crate) struct GroupSummary {
    pub group: ScimGroupRow,
    pub members: u64,
    pub mappings: u64,
}

pub(crate) fn group_not_found(id: Uuid) -> Error {
    Error::not_found("auth.scim_group_not_found", "There is no SCIM group with id `{id}`.")
        .with_param("id", id)
}

pub(crate) fn mapping_not_found(id: Uuid) -> Error {
    Error::not_found(
        "auth.scim_mapping_not_found",
        "There is no SCIM group mapping with id `{id}`.",
    )
    .with_param("id", id)
}

/// Thành viên của nhóm `group_id`. Kết nối GHI: đọc ngay sau commit luật để đồng bộ (replica có thể
/// trễ).
async fn members(tenant: &TenantContext, group_id: Uuid) -> Result<BTreeSet<Uuid>, Error> {
    let transaction = tenant.db().begin_write().await?;
    let rows = transaction
        .find::<ScimMemberRow>()
        .filter(ScimMemberRow::GROUP_ID.eq(group_id))
        .all()
        .await?;
    transaction.commit().await?;
    Ok(rows.into_iter().map(|row| row.user_id).collect())
}

impl ScimService {
    /// Một trang nhóm SCIM của khách, kèm số thành viên và số luật (hai câu cho cả trang).
    pub(crate) async fn group_summaries(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<GroupSummary>, Error> {
        let read = tenant.db().read();
        let page =
            read.find::<ScimGroupRow>().page_keyed(ScimGroupRow::ID, |row| row.id, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let mut members: HashMap<Uuid, u64> = HashMap::new();
        for row in read
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::GROUP_ID.is_in(ids.iter().copied()))
            .all()
            .await?
        {
            *members.entry(row.group_id).or_default() += 1;
        }
        let mut mappings: HashMap<Uuid, u64> = HashMap::new();
        for row in read
            .find::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.is_in(ids.iter().copied()))
            .all()
            .await?
        {
            *mappings.entry(row.group_id).or_default() += 1;
        }
        Ok(page.map(|group| GroupSummary {
            members: members.get(&group.id).copied().unwrap_or_default(),
            mappings: mappings.get(&group.id).copied().unwrap_or_default(),
            group,
        }))
    }

    /// Một trang luật ánh xạ của khách, mới nhất trước trừ `order=asc` (keyset trên khoá chính).
    pub(crate) async fn mappings_page(
        &self,
        tenant: &TenantContext,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<GroupMapping>, Error> {
        tenant
            .db()
            .read()
            .find::<ScimMappingRow>()
            .page_keyed(ScimMappingRow::ID, |row| row.id, page)
            .await
    }

    /// Thêm luật "nhóm `group_id` → role `role_id` ở nút `org_id`", rồi cấp role cho mọi thành
    /// viên hiện có của nhóm. Trả luật và kết quả đồng bộ từng thành viên (thành viên của nhóm chưa có luật có thể do token quyền thấp đưa vào
    /// — người đặt luật chịu trách nhiệm cho danh sách này, nên nó được trả về để xem lại).
    pub(crate) async fn create_mapping(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        group_id: Uuid,
        org_id: Uuid,
        role_id: Uuid,
    ) -> Result<(GroupMapping, SyncReport), Error> {
        // Luật mới cấp role qua SCIM: cần tính năng gói như token SCIM (gỡ luật, xem thì không cần — chỉ bớt quyền).
        self.entitlements.require_feature(tenant.id(), &super::SCIM_FEATURE).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng nhóm như khi ghi thành viên (`update_group`): luật mới và một lần thêm thành viên
        // nối đuôi nhau, nên lần thêm thành viên luôn thấy luật đã commit và kiểm theo nó — không còn
        // khe để một người lọt vào nhóm đã có luật mà người đưa vào không cấp được role (Postgres;
        // SQLite vốn một bên ghi).
        let Some(found) = transaction
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::ID.eq(group_id))
            .for_update()
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Err(group_not_found(group_id));
        };
        let roles = BTreeSet::from([role_id]);
        let mut problems = crate::role::grant_problems(
            &transaction,
            tenant,
            self.roles.catalog(),
            principal,
            "",
            org_id,
            &roles,
        )
        .await?;
        // Luật cấp role MÃI cho mọi người vào nhóm sau này (qua token của bất kỳ ai): người đặt luật phải cấp được role
        // bằng quyền lâu dài của mình — role đủ điều kiện đang kích hoạt tạm không đủ, không thì quyền tạm để lại quyền
        // lâu dài. Người của khách vào trực tiếp: xét membership thường trực của họ. Nhân sự nền tảng vào bằng lần cấp hỗ
        // trợ (có hạn) không có quyền lâu dài ở khách: không đặt luật. Uỷ quyền của khách cha là lâu dài: giữ như cũ.
        let support = matches!(principal.access(), autoxide_kernel::access::AccessPath::Support(_))
            || principal.operator_from().is_some();
        let direct = principal.access() == autoxide_kernel::access::AccessPath::Direct;
        // Lệnh của agent: người duyệt cũng phải cấp được bằng quyền lâu dài (người từ khách khác vào duyệt không có quyền đó).
        let approver = crate::role::behind(principal)
            .into_iter()
            .filter(|person| *person != principal.user_id());
        let own = (direct || support).then(|| principal.user_id());
        let mut about = principal.user_id();
        for person in own.into_iter().chain(approver) {
            if !problems.is_empty() {
                break;
            }
            about = person;
            let lasting = if support && person == principal.user_id() {
                None
            } else {
                self.roles.lasting_principal(tenant, person).await?
            };
            let lasting =
                lasting.unwrap_or_else(|| Principal::new(person, []).in_tenant(tenant.id()));
            problems = crate::role::grant_problems(
                &transaction,
                tenant,
                self.roles.catalog(),
                &lasting,
                "",
                org_id,
                &roles,
            )
            .await?;
        }
        if let Err(error) = crate::role::refuse_grants(problems) {
            transaction.rollback().await?;
            return Err(principal.refusal_about(about, error));
        }
        // Nút ngừng hoạt động: không đặt luật cấp role ở đó (`org_frozen`), như khi gán tay.
        let unit = OrgId::from_uuid(org_id);
        if let Err(error) = OrgTree::ensure_writable(&transaction, tenant.id(), unit).await {
            transaction.rollback().await?;
            return Err(error);
        }
        let row = ScimMappingRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: Uuid::now_v7(),
            group_id,
            org_id,
            role_id,
            created_by: principal.user_id(),
            created_at: Timestamp::now(),
        };
        match transaction.insert(row.clone()).exec().await {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) => {
                return Err(Error::conflict(
                    "auth.scim_mapping_taken",
                    "This group already gives this role at this unit.",
                ));
            }
            Err(error) => return Err(error),
        }
        let event = events::ScimGroupMapped {
            after: events::ScimMapping {
                id: row.id,
                group: found.display_name.clone(),
                org_id,
                role_id,
            },
        };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), group_subject(group_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(mapping_id = %row.id, "SCIM group mapping created");
        // Luật đã commit: đồng bộ mọi thành viên, người lỗi không chặn người sau; ai đã nhận role và
        // ai lỗi đều trả về (và ghi log) — không im lặng để lại thành viên chưa đồng bộ.
        let members = members(tenant, group_id).await?;
        let mut report = self.sync_in(tenant, Actor::from(principal), principal, &members).await;
        // Chỉ người thật sự giữ role ở nút sau khi đồng bộ (không gồm tài khoản vừa bị xoá hay không
        // phải nhân sự mà lần đồng bộ bỏ qua). Đọc qua kết nối ghi: ngay sau commit, replica có thể trễ.
        let holders = holders_of(tenant, org_id, role_id, &report.synced).await?;
        report.synced.retain(|user_id| holders.contains(user_id));
        // Thành viên mà người đưa vào không cấp được role này: chờ duyệt — chỉ giữ người chờ
        // ĐÚNG luật này và chưa giữ role, để người đặt luật xem và duyệt
        // (`POST …/scim/groups/{id}/members/{user_id}/approve`).
        report.waiting.retain(|(user_id, pairs)| {
            pairs.contains(&(org_id, role_id)) && !holders.contains(user_id)
        });
        Ok((row, report))
    }

    /// Bỏ luật `id`; thành viên của nhóm mất role đó (trừ khi nhóm khác hay tay cũng cấp).
    pub(crate) async fn delete_mapping(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let Some(row) =
            transaction.find::<ScimMappingRow>().filter(ScimMappingRow::ID.eq(id)).one().await?
        else {
            transaction.rollback().await?;
            return Err(mapping_not_found(id));
        };
        // Khoá dòng nhóm như `create_mapping` / `update_group`: mọi lần đổi luật hay thành viên của
        // một nhóm nối đuôi nhau (cùng thứ tự khoá: nhóm trước).
        transaction
            .find::<ScimGroupRow>()
            .filter(ScimGroupRow::ID.eq(row.group_id))
            .for_update()
            .one()
            .await?;
        // Bỏ luật là gỡ role đó khỏi mọi thành viên nhóm: chỉ người cấp được role đó ở nút đó mới
        // bỏ được (cùng luật như khi đặt luật).
        let taken = [(row.org_id, row.role_id)];
        if let Err(error) = crate::role::require_grantable(
            &transaction,
            tenant,
            self.roles.catalog(),
            principal,
            &[],
            &taken,
        )
        .await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        let deleted =
            transaction.delete::<ScimMappingRow>().filter(ScimMappingRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(mapping_not_found(id));
        }
        let event = events::ScimGroupUnmapped {
            before: events::RemovedScimMapping {
                id,
                group_id: row.group_id,
                org_id: row.org_id,
                role_id: row.role_id,
            },
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                group_subject(row.group_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(mapping_id = %id, "SCIM group mapping deleted");
        let members = members(tenant, row.group_id).await?;
        let report = self.sync_in(tenant, Actor::from(principal), principal, &members).await;
        match report.failed.into_iter().next() {
            Some((_, error)) => Err(error),
            None => Ok(()),
        }
    }
}

/// Những người trong `users` đang giữ role `role_id` ở nút `org_id` (dòng cũ `org_id` NULL là gốc).
async fn holders_of(
    tenant: &TenantContext,
    org_id: Uuid,
    role_id: Uuid,
    users: &[Uuid],
) -> Result<BTreeSet<Uuid>, Error> {
    use crate::role::entity::UserRoleRow;
    if users.is_empty() {
        return Ok(BTreeSet::new());
    }
    let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
    let at_org = if org_id == root {
        Cond::any().with(UserRoleRow::ORG_ID.eq(Some(org_id))).with(UserRoleRow::ORG_ID.is_null())
    } else {
        UserRoleRow::ORG_ID.eq(Some(org_id))
    };
    // Kết nối ghi (transaction ngắn chỉ đọc): ngay sau commit, replica có thể trễ.
    let transaction = tenant.db().begin_write().await?;
    let rows = transaction
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ROLE_ID.eq(role_id))
        .filter(UserRoleRow::USER_ID.is_in(users.iter().copied()))
        .filter(at_org)
        .all()
        .await?;
    transaction.commit().await?;
    Ok(rows.into_iter().map(|row| row.user_id).collect())
}

/// Nhóm chưa có luật ánh xạ nào: thành viên của nó không nhận role gì từ nhóm.
fn unmapped<H: Handle<Access = InTenant>>(handle: &H) -> Find<'_, H, ScimGroupRow> {
    let mapped = handle.sub(ScimMappingRow::GROUP_ID);
    handle.find::<ScimGroupRow>().filter(!ScimGroupRow::ID.in_sub(mapped))
}

/// Nguồn việc `auth.scim_unmapped_groups` (hộp việc): nhóm SCIM chưa có luật ánh xạ.
pub(crate) struct UnmappedGroups;

#[autoxide_kernel::async_trait]
impl WorkSource for UnmappedGroups {
    fn id(&self) -> &'static str {
        "auth.scim_unmapped_groups"
    }

    fn permission(&self) -> Permission {
        SCIM_MANAGE
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        _: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        Ok(unmapped(&tenant.db().read()).count().await?.unsigned_abs())
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        _: &Principal,
        _: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        let page = PageRequest::first(u32::from(limit), autoxide_kernel::pagination::Order::Asc);
        let rows = unmapped(&tenant.db().read())
            .page_keyed(ScimGroupRow::ID, |row| row.id, &page)
            .await?
            .data;
        Ok(rows
            .into_iter()
            .map(|row| {
                WorkItem::new(
                    row.id.to_string(),
                    Severity::Attention,
                    "Map the SCIM group {group} to roles; its members get no roles from it yet",
                    "organization.access",
                )
                .param("group", row.display_name)
            })
            .collect())
    }
}
