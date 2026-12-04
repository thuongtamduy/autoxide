//! Event module `tax` phát. `tax.pack_imported` ghi ở khách nền tảng (dữ liệu dùng chung);
//! `tax.profile_changed` ở khách có hồ sơ.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const PACK_IMPORTED: EventInfo =
    EventInfo::of::<PackImported>("A tax data pack was imported.").about_tenant();

pub(crate) const PROFILE_CHANGED: EventInfo =
    EventInfo::of::<ProfileChanged>("The tax profile of an organization unit was set.")
        .about_unit();

/// Payload of `tax.pack_imported`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PackImported {
    /// The pack's code.
    pub code: String,
    /// The imported pack version.
    pub version: i64,
    /// How many rates the pack holds.
    pub rates: usize,
}

impl Event for PackImported {
    const NAME: &'static str = "tax.pack_imported";
}

/// Payload of `tax.profile_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProfileChanged {
    /// The organization unit whose profile was set.
    pub org_id: Uuid,
    /// The tax regime now in force.
    pub regime: String,
    /// `true` when the profile was created, `false` when it replaced an earlier one.
    pub created: bool,
}

impl Event for ProfileChanged {
    const NAME: &'static str = "tax.profile_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![PACK_IMPORTED, PROFILE_CHANGED]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Payload có kiểu phải cho ra đúng JSON như khi còn dựng bằng `json!` (hợp đồng với module khác).
    #[test]
    fn payload_giu_nguyen_json() {
        let org = Uuid::now_v7();
        let imported = PackImported { code: "vn".to_owned(), version: 3, rates: 12 };
        assert_eq!(
            serde_json::to_value(imported).unwrap(),
            json!({"code": "vn", "version": 3, "rates": 12})
        );
        let changed = ProfileChanged { org_id: org, regime: "deduction".to_owned(), created: true };
        assert_eq!(
            serde_json::to_value(changed).unwrap(),
            json!({"org_id": org, "regime": "deduction", "created": true})
        );
    }

    #[test]
    fn moi_event_co_schema_payload() {
        for event in all() {
            assert!(event.payload_schema().is_some(), "{} has no payload schema", event.name());
        }
    }
}
