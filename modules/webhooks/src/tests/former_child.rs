//! Nâng từ bản 0.9: webhook mà người của khách cha cũ dựng ở khách con thì tạm dừng, không xoá; mọi webhook khác giữ nguyên.
//! Cả SQLite và Postgres.

use autoxide_kernel::database::Database;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

/// Migration của module ở bản 0.9.1.
const RELEASED: &[&str] = &[
    "m0001_create_webhooks",
    "m0002_endpoint_load",
    "m0003_delivery_list_indexes",
    "m0004_delivery_bodies",
];

/// Trạng thái mong đợi của một endpoint sau khi nâng: (tên, đang tắt, lý do).
type State = (String, bool, Option<String>);

async fn seed(database: &Database) {
    let write = all_tenants(database).begin_write().await.unwrap();
    let now = Timestamp::now();
    let (child, other) = (Uuid::now_v7(), Uuid::now_v7());
    for (id, slug, child_until) in [(child, "child", Some(now)), (other, "other", None)] {
        let sql = "INSERT INTO kernel_tenants (id, slug, name, status, child_until, created_at, updated_at) \
                   VALUES (:id, :slug, :slug, 'active', :until, :now, :now)";
        let insert = write.sql(sql).bind("id", id).bind("slug", slug.to_owned());
        insert.bind("until", child_until).bind("now", now).execute().await.unwrap();
    }
    let person = Some(Uuid::now_v7());
    for (tenant, name, owner, off, reason) in [
        (child, "outsider", None, None, None),
        (child, "own person", person, None, None),
        (child, "outsider, turned off", None, Some(now), None),
        (child, "outsider, failing", None, Some(now), Some("delivery_failing")),
        (other, "never a child", None, None, None),
    ] {
        let sql = "INSERT INTO webhooks_endpoint (tenant_id, id, url, description, secret, events, disabled_at, \
                   paused_reason, created_at, updated_at, owner_id, header_names, failures) \
                   VALUES (:tenant, :id, 'https://example.com/hook', :name, 'sealed', '[\"*\"]', :off, :reason, :now, \
                   :now, :owner, '[]', 0)";
        let insert = write.sql(sql).bind("tenant", tenant).bind("id", Uuid::now_v7());
        let insert = insert.bind("name", name.to_owned()).bind("off", off).bind("now", now);
        let insert = insert.bind("reason", reason.map(str::to_owned)).bind("owner", owner);
        insert.execute().await.unwrap();
    }
    write.commit().await.unwrap();
}

async fn states(database: &Database) -> Vec<State> {
    let sql = "SELECT description, disabled_at, paused_reason FROM webhooks_endpoint ORDER BY description";
    let read = all_tenants(database).read();
    let rows = read.sql(sql).all::<(String, Option<Timestamp>, Option<String>)>().await.unwrap();
    rows.into_iter().map(|(name, off, why)| (name, off.is_some(), why)).collect()
}

#[tokio::test]
async fn webhook_nguoi_ngoai_dung_o_khach_con_cu_thi_tam_dung() {
    let check = async |database: &Database, (): &()| states(database).await;
    let (first, again) =
        TestDatabase::run_upgrade(crate::module(), RELEASED, seed, check).await.unwrap();
    let state =
        |name: &str, off: bool, why: Option<&str>| (name.to_owned(), off, why.map(str::to_owned));
    let expect = [
        state("never a child", false, None),
        state("outsider", true, Some("creator_outside_tenant")),
        state("outsider, failing", true, Some("delivery_failing")),
        state("outsider, turned off", true, None),
        state("own person", false, None),
    ];
    assert_eq!(first, expect);
    assert_eq!(again, expect, "after a rollback and a second upgrade");
}
