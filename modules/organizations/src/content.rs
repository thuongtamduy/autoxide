//! Tên đơn vị và nhóm cho bộ quét nội dung (module ở repo riêng). Nhân sự đặt chúng và không công khai: chỉ đọc trên máy
//! chủ này (`here`), không gửi ra ngoài.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Want,
};
use uuid::Uuid;

use crate::entity::{Group, Unit};
use crate::permissions::UNITS_READ;

const UNIT: &str = "organizations.unit";
const GROUP: &str = "organizations.group";

pub(crate) const KINDS: &[ContentKind] = &[
    ContentKind::new(
        UNIT,
        "organization unit",
        "/api/v1/organizations/units/{id}",
        UNITS_READ.permission(),
    )
    .changed_by(&["organizations.unit_created", "organizations.unit_updated"]),
    ContentKind::new(
        GROUP,
        "unit group",
        "/api/v1/organizations/groups/{id}",
        UNITS_READ.permission(),
    )
    .changed_by(&["organizations.group_created", "organizations.group_updated"])
    .removed_by(&["organizations.group_deleted"]),
];

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::here(UNIT, "name", &["CreateUnitRequest.name", "UpdateUnitRequest.name"]),
    ContentField::here(UNIT, "code", &["CreateUnitRequest.code", "UpdateUnitRequest.code"]),
    ContentField::here(GROUP, "name", &["CreateGroupRequest.name", "UpdateGroupRequest.name"]),
    ContentField::here(
        GROUP,
        "description",
        &["CreateGroupRequest.description", "UpdateGroupRequest.description"],
    ),
    ContentField::never(
        "A postal address: it may be where a person lives.",
        &[
            "CreateUnitRequest.commune_code",
            "CreateUnitRequest.country",
            "CreateUnitRequest.line",
            "CreateUnitRequest.province_code",
            "UpdateUnitRequest.commune_code",
            "UpdateUnitRequest.country",
            "UpdateUnitRequest.line",
            "UpdateUnitRequest.province_code",
        ],
    ),
    ContentField::never(
        "The few kinds of units an administrator sets up once (store, warehouse, region).",
        &[
            "CreateUnitRequest.unit_type",
            "CreateUnitTypeRequest.code",
            "CreateUnitTypeRequest.description",
            "CreateUnitTypeRequest.name",
            "UpdateUnitRequest.unit_type",
            "UpdateUnitTypeRequest.description",
            "UpdateUnitTypeRequest.name",
        ],
    ),
    ContentField::never(
        "The value of a setting, or why a unit was suspended or archived: for administrators only.",
        &["SettingValueRequest.value", "UnitStatusRequest.reason"],
    ),
];

pub(crate) struct OrgContent;

#[autoxide_kernel::async_trait]
impl ContentSource for OrgContent {
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        _want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let read = tenant.db().read_latest();
        let ids = ids.iter().copied();
        if kind == GROUP {
            let groups = read.find::<Group>().filter(Group::ID.is_in(ids)).all().await?;
            // Nhóm vắt qua nhiều nhánh: của cả khách.
            let root = root_of(tenant.id()).as_uuid();
            let records = groups.into_iter().map(|group| {
                let mut record = ContentRecord::new(group.id, root, group.name.as_str(), false);
                record.text("name", None, group.name);
                record.text("description", None, group.description.unwrap_or_default());
                record
            });
            return Ok(records.collect());
        }
        let units = read.find::<Unit>().filter(Unit::ID.is_in(ids)).all().await?;
        let records = units.into_iter().map(|unit| {
            // Đơn vị thuộc về chính nó: ai xem được đơn vị thì xem được tên của nó.
            let mut record = ContentRecord::new(unit.id, unit.id, unit.name.as_str(), false);
            record.text("name", None, unit.name);
            record.text("code", None, unit.code.unwrap_or_default());
            record
        });
        Ok(records.collect())
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let ids: Vec<(Uuid,)> = if kind == GROUP {
            let groups = read.find::<Group>().filter(Group::ID.gt(after)).order_asc(Group::ID);
            groups.limit(limit).select((Group::ID,)).all().await?
        } else {
            let units = read.find::<Unit>().filter(Unit::ID.gt(after)).order_asc(Unit::ID);
            units.limit(limit).select((Unit::ID,)).all().await?
        };
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}
