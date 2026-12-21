//! Nâng từ bản 0.0.8 (tới `m0009`, theo `crates/app/migration-releases.json`) qua `m0012_user_name_search` trên dữ liệu
//! thật: mọi người dùng có sẵn của mọi khách — hơn hai lô của bước dữ liệu — có `name_folded = fold(name)`, cột khác
//! giữ nguyên; lùi về 0.0.8 rồi nâng lại cho cùng kết quả. Cả SQLite và Postgres.

use autoxide_kernel::database::Database;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::search::fold;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

/// Migration của module ở bản 0.0.8.
const RELEASED: &[&str] = &[
    "h0001_jobs_dead_letter_idx",
    "m0001_create_auth",
    "m0002_totp_failures",
    "m0003_service_accounts",
    "m0004_pending_registrations",
    "m0005_list_indexes",
    "m0006_delegation_role_index",
    "m0007_role_permission_index",
    "m0008_refresh_signed_out",
    "m0009_membership_unit_user_index",
];

/// Hơn hai lô 500 dòng của bước dữ liệu.
const USERS: usize = 1203;

/// Tên có dấu, hoa thường lẫn lộn, ký tự ngoài tiếng Việt, rỗng.
const NAMES: &[&str] =
    &["Nguyễn Văn Ánh", "ĐẶNG THỊ HỒNG", "Zoë Straße", "", "plain ascii", "Ωμέγα"];

/// (id, tên, `updated_at`) của người dùng đã ghi theo dạng bảng của 0.0.8.
type Seeded = Vec<(Uuid, String, Timestamp)>;

async fn seed(database: &Database) -> Seeded {
    let tenants = [Uuid::now_v7(), Uuid::now_v7()];
    let updated = Timestamp::from_unix_seconds(1_700_000_000).unwrap();
    let tx = all_tenants(database).begin_write().await.unwrap();
    let mut seeded = Vec::with_capacity(USERS);
    for index in 0..USERS {
        let id = Uuid::now_v7();
        let name = format!("{} {index}", NAMES[index % NAMES.len()]);
        tx.sql(
            "INSERT INTO auth_user (tenant_id, id, email, name, created_at, updated_at) \
             VALUES (:tid, :id, :email, :name, :at, :at)",
        )
        .bind("tid", tenants[index % 2])
        .bind("id", id)
        .bind("email", format!("user{index}@example.com"))
        .bind("name", name.clone())
        .bind("at", updated)
        .execute()
        .await
        .unwrap();
        seeded.push((id, name, updated));
    }
    tx.commit().await.unwrap();
    seeded
}

async fn check(database: &Database, seeded: &Seeded) {
    let mut rows = all_tenants(database)
        .read()
        .sql("SELECT id, name, name_folded, updated_at FROM auth_user")
        .all::<(Uuid, String, String, Timestamp)>()
        .await
        .unwrap();
    rows.sort_by_key(|row| row.0);
    let mut expected: Vec<(Uuid, String, String, Timestamp)> = seeded
        .iter()
        .map(|(id, name, updated)| (*id, name.clone(), fold(name), *updated))
        .collect();
    expected.sort_by_key(|row| row.0);
    assert_eq!(rows, expected);
}

#[tokio::test]
async fn nang_tu_ban_0_0_8_dien_name_folded_cho_moi_nguoi_dung() {
    TestDatabase::run_upgrade(crate::module(), RELEASED, seed, check).await.unwrap();
}
