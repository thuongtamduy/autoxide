//! Nâng từ bản 0.0.1 (chỉ `m0001_create_organizations`, theo `crates/app/migration-releases.json`) lên bản hiện tại
//! trên dữ liệu thật: nút ghi theo dạng của bản đó vẫn đọc đúng bằng record hiện tại sau `m0002` (chỗ giữ hạn mức),
//! `m0003` (địa chỉ), `m0004` (bảng job); lùi về 0.0.1 rồi nâng lại không mất dòng nào. Cả SQLite và Postgres.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::unstable::db::SqlQueries as _;

use super::*;
use crate::entity::Unit;

/// Migration của module ở bản 0.0.1.
const RELEASED: &[&str] = &["m0001_create_organizations"];

/// Một nút theo dạng bảng của bản 0.0.1 (chưa có `quota_slot`, `type_slot`, `address`).
struct OldUnit {
    tenant: Uuid,
    id: Uuid,
    parent: Option<Uuid>,
    name: &'static str,
    code: Option<&'static str>,
    status: &'static str,
}

async fn seed(database: &Database) -> Vec<OldUnit> {
    let (one, two) = (Uuid::now_v7(), Uuid::now_v7());
    let region = Uuid::now_v7();
    let units = vec![
        OldUnit {
            tenant: one,
            id: region,
            parent: None,
            name: "Region North",
            code: Some("RN"),
            status: "active",
        },
        OldUnit {
            tenant: one,
            id: Uuid::now_v7(),
            parent: Some(region),
            name: "Store Hà Nội",
            code: None,
            status: "suspended",
        },
        OldUnit {
            tenant: two,
            id: Uuid::now_v7(),
            parent: None,
            name: "Other tenant",
            code: None,
            status: "pending",
        },
    ];
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    for unit in &units {
        transaction
            .sql(
                "INSERT INTO organizations_unit (id, tenant_id, parent_id, unit_type, name, search_text, code, \
                 status, status_reason, created_by, created_at, updated_at) VALUES (:id, :tid, :parent, \
                 'store', :name, :search, :code, :status, NULL, NULL, :now, :now)",
            )
            .bind("id", unit.id)
            .bind("tid", unit.tenant)
            .bind("parent", unit.parent)
            .bind("name", unit.name.to_owned())
            .bind("search", unit.name.to_lowercase())
            .bind("code", unit.code.map(str::to_owned))
            .bind("status", unit.status.to_owned())
            .bind("now", Timestamp::now())
            .execute()
            .await
            .unwrap();
    }
    transaction.commit().await.unwrap();
    units
}

/// Đọc lại bằng record hiện tại: đủ dòng, giữ nguyên giá trị cũ, cột mới để trống.
async fn check(database: &Database, seeded: &Vec<OldUnit>) {
    let rows = autoxide_testkit::all_tenants(database).read().find::<Unit>().all().await.unwrap();
    assert_eq!(rows.len(), seeded.len(), "{rows:#?}");
    for old in seeded {
        let row = rows.iter().find(|row| row.id == old.id).unwrap();
        assert_eq!(row.tenant_id.as_uuid(), old.tenant);
        assert_eq!(row.parent_id, old.parent);
        assert_eq!(row.name, old.name);
        assert_eq!(row.code.as_deref(), old.code);
        assert_eq!(row.status, old.status);
        // Nút có sẵn: chỗ giữ lúc tạo (`NULL`), chưa có địa chỉ.
        assert_eq!((row.quota_slot, row.type_slot, row.address.as_deref()), (None, None, None));
    }
}

#[tokio::test]
async fn nang_tu_ban_0_0_1_giu_nguyen_nut_co_san() {
    TestDatabase::run_upgrade(crate::module(), RELEASED, seed, check).await.unwrap();
}
