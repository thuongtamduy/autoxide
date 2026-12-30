//! Exporter `auth.members`: ai giữ role nào ở đơn vị nào, một dòng mỗi membership. Đọc bằng chính
//! `RoleService::list_memberships` mà `GET /memberships` dùng, thêm email và tên của người đó.
//!
//! Permission của exporter là `auth.read_personal`, không phải `auth.users.read`: file có email đầy đủ, và kernel chỉ đòi
//! "vừa xác nhận lại" (khi khách bật cho quyền này) với permission của exporter, lúc xin file và lúc tải — job chạy nền
//! không còn phiên để hỏi. `auth.users.read` kiểm ở mỗi trang.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::OrgId;
use uuid::Uuid;

use crate::permissions::{READ_PERSONAL, USERS_READ};
use crate::role::{MembershipFilter, RoleService};
use crate::user::entity::UserRow;

const COLUMNS: [ExportColumn; 12] = [
    ExportColumn::new("user_id", ColumnKind::Uuid, "Id of the account."),
    ExportColumn::text("email", "Email of the account; empty for a service account."),
    ExportColumn::text("name", "Display name."),
    ExportColumn::text("kind", "`person`, or `service` for a service account."),
    ExportColumn::new(
        "disabled_at",
        ColumnKind::Timestamp,
        "When the account was disabled; empty while active.",
    ),
    ExportColumn::new(
        "org_id",
        ColumnKind::Uuid,
        "Unit where the role is held; the tenant's id for the root unit.",
    ),
    ExportColumn::text("unit", "Name of the unit."),
    ExportColumn::new("role_id", ColumnKind::Uuid, "Id of the role."),
    ExportColumn::text("role", "Name of the role."),
    ExportColumn::new(
        "eligible",
        ColumnKind::Boolean,
        "`true`: the role is in effect only while the person activates it.",
    ),
    ExportColumn::new(
        "conditional",
        ColumnKind::Boolean,
        "`true`: the role is in effect only from some networks or at some hours.",
    ),
    ExportColumn::new("since", ColumnKind::Timestamp, "When the role was given."),
];

/// Cùng nghĩa với tham số cùng tên của `GET /memberships`.
const FILTERS: [ExportFilter; 2] = [
    ExportFilter::uuid(
        "org_id",
        "Only roles held on this unit itself, not on the units above or below it.",
    ),
    ExportFilter::uuid("role_id", "Only this role."),
];

/// Exporter `auth.members`.
pub(crate) const MEMBERS_EXPORT: Exporter = Exporter::new(
    "auth.members",
    "Who holds which role in which organization unit, one row per role held. People without a role are not \
     in it; a person whose roles are replaced while the file is written may be in it twice. Also needs `auth.users.read`.",
    READ_PERSONAL,
    &COLUMNS,
)
.filters(&FILTERS);

/// Phần của `auth` cho exporter `auth.members`.
pub(crate) struct MembersExport {
    pub roles: Arc<RoleService>,
    /// Tên đơn vị; `None`: chương trình không có module tổ chức.
    pub orgs: Option<Arc<dyn autoxide_organizations::api::OrgDirectory>>,
}

#[autoxide_kernel::async_trait]
impl ExportHandler for MembersExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let tenant = context.tenant();
        context.principal().require(&USERS_READ)?;
        context.principal().require(&READ_PERSONAL)?;
        let filter = MembershipFilter {
            org_id: context.filters().uuid("org_id")?,
            role_id: context.filters().uuid("role_id")?,
            ..MembershipFilter::default()
        };
        let rows = self.roles.list_memberships(tenant, context.principal(), &filter, page).await?;
        let people: BTreeSet<Uuid> = rows.data.iter().map(|row| row.user_id).collect();
        let people: HashMap<Uuid, UserRow> = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(people))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        let places: BTreeSet<Uuid> = rows.data.iter().map(|row| row.org_id).collect();
        let places: Vec<OrgId> = places.into_iter().map(OrgId::from_uuid).collect();
        let units: HashMap<Uuid, String> = match &self.orgs {
            Some(orgs) => orgs
                .units(tenant, &places)
                .await?
                .into_iter()
                .map(|unit| (unit.id.as_uuid(), unit.name))
                .collect(),
            None => HashMap::new(),
        };
        Ok(rows.map(|row| {
            let person = people.get(&row.user_id);
            ExportRow::new()
                .with("user_id", row.user_id)
                .with("email", person.map(|person| person.email.clone()))
                .with("name", person.map(|person| person.name.clone()))
                .with("kind", person.map(|person| person.kind.clone()))
                .with("disabled_at", person.and_then(|person| person.disabled_at))
                .with("org_id", row.org_id)
                .with("unit", units.get(&row.org_id).cloned())
                .with("role_id", row.role_id)
                .with("role", row.role_name)
                .with("eligible", row.eligible)
                .with("conditional", row.conditional)
                .with("since", row.created_at)
        }))
    }
}
