//! Event module `address` phát.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const DATASET_IMPORTED: EventInfo = EventInfo::of::<DatasetImported>(
    "A new official list of administrative units was imported (`dataset`: source, effective date, counts, units opened and closed).",
);

/// Payload of `address.dataset_imported`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DatasetImported {
    pub dataset: DatasetSummary,
}

/// An imported list of administrative units.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DatasetSummary {
    pub id: Uuid,
    /// ISO 3166-1 alpha-2 country code.
    pub country: String,
    /// The official source's title.
    pub title: String,
    /// The day the list takes effect (`YYYY-MM-DD`).
    pub effective_from: String,
    /// Provinces in the list.
    pub provinces: usize,
    /// Communes in the list.
    pub communes: usize,
    /// Units that start existing with this list.
    pub opened: usize,
    /// Units that stop existing with this list.
    pub closed: usize,
}

impl Event for DatasetImported {
    const NAME: &'static str = "address.dataset_imported";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![DATASET_IMPORTED]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        let id = Uuid::now_v7();
        let event = DatasetImported {
            dataset: DatasetSummary {
                id,
                country: "VN".into(),
                title: "List".into(),
                effective_from: "2025-07-01".into(),
                provinces: 34,
                communes: 3321,
                opened: 3355,
                closed: 0,
            },
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({"dataset": {
                "id": id, "country": "VN", "title": "List", "effective_from": "2025-07-01",
                "provinces": 34, "communes": 3321, "opened": 3355, "closed": 0,
            }})
        );
    }
}
