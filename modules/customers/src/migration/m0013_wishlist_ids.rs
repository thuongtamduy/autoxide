//! Cột `id` (UUIDv7) của `customers_wishlist_items`, để `GET /me/wishlist` phân trang bằng cursor như mọi
//! danh sách (bước 70 P9): khoá chính (`tenant_id`, `profile_id`, `product_id`,
//! `variant_key`) không có một UUID duy nhất cho `fetch_page`.
//!
//! - Dòng có sẵn được cấp ID ở đây, sinh trong ứng dụng (`Uuid::now_v7`, không dùng hàm sinh ID của
//!   database), theo lô 500 dòng, lần lượt theo `added_at` (rồi khoá chính): `now_v7` tăng dần trong một
//!   tiến trình, nên thứ tự ID của dòng cũ đúng thứ tự thêm vào — danh sách theo ID (mới nhất trước) giữ
//!   nghĩa "thêm gần nhất trước" như trước. Dòng mới nhận ID lúc thêm (`added_at` đặt cùng lúc).
//! - Postgres: cột thành `NOT NULL` sau khi điền. SQLite không đổi được cột sang `NOT NULL` mà không dựng
//!   lại bảng: cột để nullable (như `comments_targets.uid`, m0012 của `comments`); ứng dụng luôn ghi ID,
//!   index duy nhất (`tenant_id`, `id`) giữ không trùng.
//! - Index trang (`tenant_id`, `profile_id`, `id`) cho keyset của danh sách một hồ sơ.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Index, Plan, schema};
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

pub(crate) struct Migration;

const TABLE: &str = "customers_wishlist_items";
const UNIQUE: &str = "customers_wishlist_items_id_key";
const PAGE: &str = "customers_wishlist_items_page";
/// Số dòng mỗi lô khi điền ID.
const BATCH: u64 = 500;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_wishlist_ids"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("id")));
        plan.data(FillIds);
        if plan.backend() == DatabaseBackend::Postgres {
            plan.alter_table(Alter::table(TABLE).modify_column(schema::uuid("id")));
        }
        plan.create_index(Index::unique(UNIQUE).on(TABLE, ["tenant_id", "id"]));
        plan.create_index(Index::new(PAGE).on(TABLE, ["tenant_id", "profile_id", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        for name in [PAGE, UNIQUE] {
            plan.drop_index(name, TABLE);
        }
        plan.alter_table(Alter::table(TABLE).drop_column("id"));
    }
}

/// Cấp ID cho mọi dòng có sẵn, cũ nhất trước, từng lô [`BATCH`] dòng.
struct FillIds;

#[autoxide_kernel::async_trait]
impl DataStep for FillIds {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let batch = i64::try_from(BATCH).unwrap_or(i64::MAX);
        loop {
            // Dòng chưa có ID, cũ nhất trước; dòng đã điền ra khỏi điều kiện nên không cần OFFSET.
            // tenant-scope: migration điền cột mới cho mọi dòng của mọi khách.
            let rows = db
                .sql(
                    "SELECT tenant_id, profile_id, product_id, variant_key FROM customers_wishlist_items \
                     WHERE id IS NULL \
                     ORDER BY added_at ASC, tenant_id ASC, profile_id ASC, product_id ASC, variant_key ASC \
                     LIMIT :batch",
                )
                .bind("batch", batch)
                .all::<(Uuid, Uuid, Uuid, String)>()
                .await?;
            if rows.is_empty() {
                return Ok(());
            }
            // Lô phải tiến: không dòng nào được cập nhật thì vòng sẽ lặp mãi trên cùng các dòng — báo lỗi thay vì treo.
            let mut updated = 0;
            for (owner, profile, product, variant) in rows {
                updated += db
                    .sql(
                        "UPDATE customers_wishlist_items SET id = :id WHERE tenant_id = :owner \
                         AND profile_id = :profile AND product_id = :product AND variant_key = :variant",
                    )
                    .bind("id", Uuid::now_v7())
                    .bind("owner", owner)
                    .bind("profile", profile)
                    .bind("product", product)
                    .bind("variant", variant)
                    .execute()
                    .await?;
            }
            if updated == 0 {
                return Err(Error::internal(
                    "filling the new `id` column made no progress: a batch of rows without an id matched no \
                     update",
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::time::Duration as Span;
    use autoxide_kernel::time::Timestamp;
    use autoxide_kernel::unstable::config::{Config, ConfigSource};
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestDatabase;

    use super::*;

    // `id` đặt tên rõ bằng `AS`: SQLite đặt tên cột kết quả của `SELECT "id"` (cột thêm bằng `ALTER TABLE`)
    // là `"id"` kèm ngoặc kép. Dòng còn `NULL` kiểm riêng ở [`nulls`].
    async fn ids(database: &Database) -> Vec<(Uuid, Uuid)> {
        autoxide_testkit::all_tenants(database)
            .read()
            .sql(&format!("SELECT id, product_id FROM {TABLE} ORDER BY added_at ASC"))
            .all::<(Uuid, Uuid)>()
            .await
            .unwrap()
    }

    async fn nulls(database: &Database) -> usize {
        autoxide_testkit::all_tenants(database)
            .read()
            .sql(&format!("SELECT product_id FROM {TABLE} WHERE id IS NULL"))
            .all::<(Uuid,)>()
            .await
            .unwrap()
            .len()
    }

    /// Dòng có sẵn (hơn một lô) được cấp ID khác nhau, thứ tự ID đúng thứ tự `added_at`; cột duy nhất trong
    /// khách; `down` bỏ cột. Cả SQLite và Postgres.
    #[tokio::test]
    async fn dong_cu_duoc_cap_id_theo_thu_tu_them() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let database =
                Database::connect(&reader.finish(config).unwrap().0.database).await.unwrap();
            // Mọi migration đứng trước `m0013` (tìm theo tên: sau nó còn migration khác, vd `k0002_trace_context`).
            let mut before = crate::migration::all();
            let at = before.iter().position(|step| step.name() == "m0013_wishlist_ids").unwrap();
            before.truncate(at);
            Migrator::new(vec![ModuleMigrations::new("customers", before)])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            let tenant = Uuid::now_v7();
            let profile = Uuid::now_v7();
            let start = Timestamp::now() - Span::from_hours(48);
            // Hơn một lô (`BATCH`), thêm theo thứ tự ngược với thời điểm để thứ tự ghi không trùng thứ tự `added_at`.
            let count = BATCH + 7;
            let mut products = Vec::new();
            for step in (0..count).rev() {
                let product = Uuid::now_v7();
                let added = start + Span::from_secs(<i64 as TryFrom<u64>>::try_from(step).unwrap());
                products.push((added, product));
                let tx = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
                tx.sql(&format!(
                    "INSERT INTO {TABLE} (tenant_id, profile_id, product_id, variant_key, added_at) \
                     VALUES (:owner_tenant, :profile, :product, '', :added)"
                ))
                .bind("owner_tenant", tenant)
                .bind("profile", profile)
                .bind("product", product)
                .bind("added", added)
                .execute()
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
            Migrator::new(vec![ModuleMigrations::new("customers", crate::migration::all())])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            assert_eq!(nulls(&database).await, 0);
            let found = ids(&database).await;
            assert_eq!(found.len() as u64, count);
            products.sort();
            let in_order: Vec<Uuid> = products.iter().map(|(_, product)| *product).collect();
            assert_eq!(found.iter().map(|(_, product)| *product).collect::<Vec<_>>(), in_order);
            let assigned: Vec<Uuid> = found.iter().map(|(id, _)| *id).collect();
            assert!(assigned.iter().all(|id| id.get_version_num() == 7));
            assert!(
                assigned.windows(2).all(|pair| pair[0] < pair[1]),
                "ID order is the added order"
            );

            // Dòng mới nhận ID của ứng dụng; trùng ID trong cùng khách bị chặn.
            let fresh = Uuid::now_v7();
            let insert = async |id: Uuid, product: Uuid| {
                let tx = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
                let outcome = tx
                    .sql(&format!(
                        "INSERT INTO {TABLE} (id, tenant_id, profile_id, product_id, variant_key, added_at) \
                         VALUES (:id, :owner_tenant, :profile, :product, '', :added)"
                    ))
                    .bind("id", id)
                    .bind("owner_tenant", tenant)
                    .bind("profile", profile)
                    .bind("product", product)
                    .bind("added", Timestamp::now())
                    .execute()
                    .await;
                if outcome.is_ok() {
                    tx.commit().await.unwrap();
                }
                outcome
            };
            insert(fresh, Uuid::now_v7()).await.unwrap();
            assert!(insert(fresh, Uuid::now_v7()).await.is_err());
            assert_eq!(ids(&database).await.last().unwrap().0, fresh);

            let migrator =
                Migrator::new(vec![ModuleMigrations::new("customers", crate::migration::all())])
                    .unwrap();
            // Lùi mọi migration từ `m0013` trở đi (gồm các bước thêm sau nó).
            let steps = crate::migration::all().len() - at;
            migrator
                .down(&database, "customers", <u32 as TryFrom<usize>>::try_from(steps).unwrap())
                .await
                .unwrap();
            let rows = autoxide_testkit::all_tenants(&database)
                .read()
                .sql(&format!("SELECT product_id FROM {TABLE}"))
                .all::<(Uuid,)>()
                .await
                .unwrap();
            assert_eq!(rows.len() as u64, count + 1);
        })
        .await
        .unwrap();
    }
}
