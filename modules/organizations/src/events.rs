//! Event module `organizations` phát, cùng hình dạng `{"before": …, "after": …}` với mọi module.
//! Ghi CÙNG transaction với thay đổi.

use autoxide_address::api::Address;
use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

pub(crate) const UNIT_CREATED: EventInfo =
    EventInfo::of::<UnitCreated>("An organization unit was created.").about_unit();
pub(crate) const UNIT_UPDATED: EventInfo =
    EventInfo::of::<UnitUpdated>("An organization unit was renamed or its code changed.")
        .about_unit();
pub(crate) const UNIT_MOVED: EventInfo = EventInfo::of::<UnitMoved>(
    "An organization unit, with everything below it, moved under another parent.",
)
.about_unit();
pub(crate) const UNIT_STATUS_CHANGED: EventInfo = EventInfo::of::<UnitStatusChanged>(
    "An organization unit was approved, suspended, archived or reactivated.",
)
.about_unit();
pub(crate) const SETTING_CHANGED: EventInfo = EventInfo::of::<SettingChanged>(
    "A unit set or cleared a setting; units below that do not set it themselves follow.",
)
.about_unit();
pub(crate) const PUBLIC_PROFILE_UPDATED: EventInfo = EventInfo::of::<PublicProfileUpdated>("The public profile of a unit changed (shown on websites: name, address, opening hours, pickup).",
).about_unit();
pub(crate) const UNIT_TYPE_CHANGED: EventInfo =
    EventInfo::of::<UnitTypeChanged>("A unit type was created, renamed or deleted.").about_tenant();
pub(crate) const GROUP_CREATED: EventInfo =
    EventInfo::of::<GroupCreated>("A unit group for reports was created.").about_tenant();
pub(crate) const GROUP_UPDATED: EventInfo =
    EventInfo::of::<GroupUpdated>("A unit group was renamed or its description changed.")
        .about_tenant();
pub(crate) const GROUP_DELETED: EventInfo =
    EventInfo::of::<GroupDeleted>("A unit group was deleted (report facts stay).").about_tenant();
pub(crate) const GROUP_MEMBERS_CHANGED: EventInfo = EventInfo::of::<GroupMembersChanged>(
    "Units were added to or removed from a unit group (`added`, `removed`).",
)
.about_tenant();

/// An organization unit, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitSnapshot {
    /// The unit itself.
    pub org_id: Uuid,
    /// Its parent; `null` for the root.
    pub parent_id: Option<Uuid>,
    /// Its unit type's code.
    pub unit_type: String,
    pub name: String,
    pub code: Option<String>,
    /// `pending`, `active`, `suspended` or `archived`.
    pub status: String,
}

/// Where a unit sits in the tree.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitPlacement {
    /// The unit itself.
    pub org_id: Uuid,
    /// Its parent; `null` for the root.
    pub parent_id: Option<Uuid>,
}

/// A unit's status before a change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitStatusBefore {
    /// The unit itself.
    pub org_id: Uuid,
    pub status: String,
}

/// A unit's status after a change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitStatusAfter {
    /// The unit itself.
    pub org_id: Uuid,
    /// `pending`, `active`, `suspended` or `archived`.
    pub status: String,
    /// Why, as given by the person who changed it.
    pub reason: Option<String>,
}

/// A unit type, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitTypeSnapshot {
    pub code: String,
    pub name: String,
    pub description: String,
}

/// A unit's own value of a setting.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SettingValue {
    /// The unit that sets it.
    pub org_id: Uuid,
    pub key: String,
    /// The unit's own value; `null`: not set (the unit follows its parents).
    pub value: Option<Value>,
}

/// A unit's public profile, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PublicProfileSnapshot {
    /// The unit itself.
    pub org_id: Uuid,
    /// Whether websites show it.
    pub public: bool,
    pub display_name: Option<String>,
    pub address: Option<Address>,
    /// Whether buyers can pick orders up there.
    pub pickup: bool,
}

/// A unit group for reports, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct GroupSnapshot {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
}

/// How many units joined or left a group.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MembersDelta {
    /// The group.
    pub id: Uuid,
    /// Units added.
    pub added: u64,
    /// Units removed.
    pub removed: u64,
}

/// Payload of `organizations.unit_status_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitStatusChanged {
    pub before: UnitStatusBefore,
    pub after: UnitStatusAfter,
}

/// Payload of `organizations.group_members_changed`: the group, then the units added or removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct GroupMembersChanged {
    pub before: GroupSnapshot,
    pub after: MembersDelta,
}

/// Một loại event có payload `Change<snapshot>`.
macro_rules! event {
    ($kind:ident, $snapshot:ty, $name:literal) => {
        #[doc = concat!("Payload of `", $name, "`: the record before and after.")]
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<$snapshot>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(UnitCreated, UnitSnapshot, "organizations.unit_created");
event!(UnitUpdated, UnitSnapshot, "organizations.unit_updated");
event!(UnitMoved, UnitPlacement, "organizations.unit_moved");
event!(UnitTypeChanged, UnitTypeSnapshot, "organizations.unit_type_changed");
event!(SettingChanged, SettingValue, "organizations.setting_changed");
event!(PublicProfileUpdated, PublicProfileSnapshot, "organizations.public_profile_updated");
event!(GroupCreated, GroupSnapshot, "organizations.group_created");
event!(GroupUpdated, GroupSnapshot, "organizations.group_updated");
event!(GroupDeleted, GroupSnapshot, "organizations.group_deleted");

impl Event for UnitStatusChanged {
    const NAME: &'static str = "organizations.unit_status_changed";
}

impl Event for GroupMembersChanged {
    const NAME: &'static str = "organizations.group_members_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        UNIT_CREATED,
        UNIT_UPDATED,
        UNIT_MOVED,
        UNIT_STATUS_CHANGED,
        UNIT_TYPE_CHANGED,
        SETTING_CHANGED,
        PUBLIC_PROFILE_UPDATED,
        GROUP_CREATED,
        GROUP_UPDATED,
        GROUP_DELETED,
        GROUP_MEMBERS_CHANGED,
    ]
}

pub(crate) fn unit_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("organizations.unit:{id}"))
}

pub(crate) fn type_subject(code: &str) -> Option<String> {
    Some(format!("organizations.unit_type:{code}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        let (unit, parent) = (Uuid::now_v7(), Uuid::now_v7());
        let created = UnitCreated(Change::created(UnitSnapshot {
            org_id: unit,
            parent_id: Some(parent),
            unit_type: "store".into(),
            name: "S1".into(),
            code: None,
            status: "active".into(),
        }));
        assert_eq!(
            serde_json::to_value(&created).unwrap(),
            json!({"after": {
                "org_id": unit, "parent_id": parent, "unit_type": "store", "name": "S1", "code": null,
                "status": "active",
            }})
        );
        let status = UnitStatusChanged {
            before: UnitStatusBefore { org_id: unit, status: "active".into() },
            after: UnitStatusAfter { org_id: unit, status: "suspended".into(), reason: None },
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({
                "before": {"org_id": unit, "status": "active"},
                "after": {"org_id": unit, "status": "suspended", "reason": null},
            })
        );
        let setting = SettingChanged(Change::updated(
            SettingValue { org_id: unit, key: "k".into(), value: None },
            SettingValue { org_id: unit, key: "k".into(), value: Some(json!("vi")) },
        ));
        assert_eq!(
            serde_json::to_value(&setting).unwrap(),
            json!({
                "before": {"org_id": unit, "key": "k", "value": null},
                "after": {"org_id": unit, "key": "k", "value": "vi"},
            })
        );
        let members = GroupMembersChanged {
            before: GroupSnapshot { id: unit, name: "G".into(), description: None },
            after: MembersDelta { id: unit, added: 2, removed: 0 },
        };
        assert_eq!(
            serde_json::to_value(&members).unwrap(),
            json!({
                "before": {"id": unit, "name": "G", "description": null},
                "after": {"id": unit, "added": 2, "removed": 0},
            })
        );
        let profile = PublicProfileUpdated(Change::new(
            None,
            Some(PublicProfileSnapshot {
                org_id: unit,
                public: true,
                display_name: None,
                address: None,
                pickup: false,
            }),
        ));
        assert_eq!(
            serde_json::to_value(&profile).unwrap(),
            json!({"after": {
                "org_id": unit, "public": true, "display_name": null, "address": null, "pickup": false,
            }})
        );
    }
}
