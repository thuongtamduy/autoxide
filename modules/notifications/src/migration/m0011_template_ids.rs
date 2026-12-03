//! Cột `id` (UUIDv7) của `notifications_templates`, để `GET /templates` phân trang bằng cursor như mọi danh
//! sách (bước 70 P9): khoá chính (`tenant_id`, `kind`, `channel`, `locale`) không có
//! một UUID duy nhất cho keyset.
//!
//! - Dòng có sẵn được cấp ID ở đây, sinh trong ứng dụng (`Uuid::now_v7`, không dùng hàm sinh ID của
//!   database), theo lô 500 dòng, lần lượt theo (`kind`, `channel`, `locale`): `now_v7` tăng dần trong một
//!   tiến trình, nên trong một loại, thứ tự ID của dòng cũ đúng thứ tự kênh / ngôn ngữ như danh sách cũ. Dòng
//!   mới nhận ID lúc ghi lần đầu; ghi lại (upsert) giữ ID.
//! - Postgres: cột thành `NOT NULL` sau khi điền. SQLite không đổi được cột sang `NOT NULL` mà không dựng
//!   lại bảng: cột để nullable (như `comments_targets.uid`, m0012 của `comments`); ứng dụng luôn ghi ID,
//!   index duy nhất (`tenant_id`, `id`) giữ không trùng (kể cả khi tách khách chép mẫu sang khách mới).
//! - Index trang (`tenant_id`, `kind`, `id`): danh sách theo loại rồi ID.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::{MigrationDb, Queries};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Index, Plan, schema};
use uuid::Uuid;

pub(crate) struct Migration;

const TABLE: &str = "notifications_templates";
const UNIQUE: &str = "notifications_templates_id_key";
const PAGE: &str = "notifications_templates_page";
/// Số dòng mỗi lô khi điền ID.
const BATCH: u64 = 500;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_template_ids"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("id")));
        plan.data(FillIds);
        if plan.backend() == DatabaseBackend::Postgres {
            plan.alter_table(Alter::table(TABLE).modify_column(schema::uuid("id")));
        }
        plan.create_index(Index::unique(UNIQUE).on(TABLE, ["tenant_id", "id"]));
        plan.create_index(Index::new(PAGE).on(TABLE, ["tenant_id", "kind", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        for name in [PAGE, UNIQUE] {
            plan.drop_index(name, TABLE);
        }
        plan.alter_table(Alter::table(TABLE).drop_column("id"));
    }
}

/// Cấp ID cho mọi câu thay thế có sẵn, từng lô [`BATCH`] dòng.
struct FillIds;

#[autoxide_kernel::async_trait]
impl DataStep for FillIds {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let batch = i64::try_from(BATCH).unwrap_or(i64::MAX);
        loop {
            // Dòng chưa có ID; dòng đã điền ra khỏi điều kiện nên không cần OFFSET.
            // tenant-scope: migration điền cột mới cho mọi dòng của mọi khách.
            let rows = db
                .sql(
                    "SELECT tenant_id, kind, channel, locale FROM notifications_templates WHERE id IS NULL \
                     ORDER BY kind ASC, channel ASC, locale ASC, tenant_id ASC LIMIT :batch",
                )
                .bind("batch", batch)
                .all::<(Uuid, String, String, String)>()
                .await?;
            if rows.is_empty() {
                return Ok(());
            }
            // Lô phải tiến: không dòng nào được cập nhật thì vòng sẽ lặp mãi trên cùng các dòng — báo lỗi thay vì treo.
            let mut updated = 0;
            for (owner, kind, channel, locale) in rows {
                updated += db
                    .sql(
                        "UPDATE notifications_templates SET id = :id WHERE tenant_id = :owner \
                         AND kind = :kind AND channel = :channel AND locale = :locale",
                    )
                    .bind("id", Uuid::now_v7())
                    .bind("owner", owner)
                    .bind("kind", kind)
                    .bind("channel", channel)
                    .bind("locale", locale)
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
    use autoxide_kernel::config::{Config, ConfigReader, ConfigSource};
    use autoxide_kernel::database::Database;
    use autoxide_kernel::migration::prelude::sea_orm::ConnectionTrait;
    use autoxide_kernel::migration::prelude::*;
    use autoxide_kernel::migration::{Migrator, ModuleMigrations};
    use autoxide_kernel::time::Timestamp;
    use autoxide_testkit::TestDatabase;

    use super::*;

    /// Câu thay thế có sẵn (hơn một lô, hai khách) được cấp ID khác nhau, trong một loại theo kênh rồi ngôn ngữ;
    /// ID duy nhất trong khách; `down` bỏ cột. Cả SQLite và Postgres.
    #[tokio::test]
    async fn cau_cu_duoc_cap_id_khac_nhau() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let database =
                Database::connect(&reader.finish(config).unwrap().0.database).await.unwrap();
            // Tới ngay trước / ngay sau migration này (các migration sau nó, như m0012 bỏ bảng, không chạy).
            let upto = |after: bool| {
                let mut migrations = crate::migration::all();
                let at = migrations
                    .iter()
                    .position(|migration| migration.name() == "m0011_template_ids")
                    .unwrap();
                migrations.truncate(at + usize::from(after));
                migrations
            };
            Migrator::new(vec![ModuleMigrations::new("notifications", upto(false))])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            let tenants = [Uuid::now_v7(), Uuid::now_v7()];
            let columns =
                ["tenant_id", "kind", "channel", "locale", "title", "body", "short", "updated_at"];
            let mut count = 0u64;
            for tenant in tenants {
                for step in 0..(BATCH / 2 + 3) {
                    for locale in ["vi", "en"] {
                        let insert = Query::insert()
                            .into_table(Alias::new(TABLE))
                            .columns(columns.map(Alias::new))
                            .values_panic([
                                tenant.into(),
                                format!("shop.kind_{step:04}").into(),
                                "email".into(),
                                locale.into(),
                                "T".into(),
                                "B".into(),
                                "S".into(),
                                Timestamp::now().into(),
                            ])
                            .to_owned();
                        database.write().execute(&insert).await.unwrap();
                        count += 1;
                    }
                }
            }
            assert!(count > BATCH);
            Migrator::new(vec![ModuleMigrations::new("notifications", upto(true))])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            // `id` đặt tên rõ bằng `AS`: SQLite đặt tên cột kết quả của `SELECT "id"` (cột thêm bằng `ALTER
            // TABLE`) là `"id"` kèm ngoặc kép.
            let select = Query::select()
                .expr_as(Expr::col("id"), Alias::new("id"))
                .columns(["tenant_id", "kind", "locale"])
                .from(TABLE)
                .to_owned();
            let rows = database.read().query_all(&select).await.unwrap();
            assert_eq!(rows.len() as u64, count);
            let nulls = Query::select()
                .column("kind")
                .from(TABLE)
                .and_where(Expr::col("id").is_null())
                .to_owned();
            assert!(database.read().query_all(&nulls).await.unwrap().is_empty());
            let mut ids: Vec<Uuid> = Vec::new();
            for row in &rows {
                let id: Uuid = row.try_get("", "id").unwrap();
                assert_eq!(id.get_version_num(), 7);
                ids.push(id);
            }
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len() as u64, count, "every row has its own id");
            // Trong một loại của một khách: `en` (cấp trước theo thứ tự chữ) có ID nhỏ hơn `vi`.
            let id_of = |kind: &str, locale: &str| -> Uuid {
                rows.iter()
                    .find(|row| {
                        row.try_get::<Uuid>("", "tenant_id").unwrap() == tenants[0]
                            && row.try_get::<String>("", "kind").unwrap() == kind
                            && row.try_get::<String>("", "locale").unwrap() == locale
                    })
                    .map(|row| row.try_get::<Uuid>("", "id").unwrap())
                    .unwrap()
            };
            assert!(id_of("shop.kind_0001", "en") < id_of("shop.kind_0001", "vi"));

            // Trùng ID trong cùng khách bị chặn.
            let taken = id_of("shop.kind_0000", "en");
            let duplicate = Query::update()
                .table(TABLE)
                .value("id", taken)
                .and_where(Expr::col("tenant_id").eq(tenants[0]))
                .and_where(Expr::col("kind").eq("shop.kind_0002"))
                .and_where(Expr::col("locale").eq("en"))
                .to_owned();
            assert!(database.write().execute(&duplicate).await.is_err());

            let migrator =
                Migrator::new(vec![ModuleMigrations::new("notifications", upto(true))]).unwrap();
            migrator.down(&database, "notifications", 1).await.unwrap();
            let select = Query::select().column("kind").from(TABLE).to_owned();
            assert_eq!(database.read().query_all(&select).await.unwrap().len() as u64, count);
        })
        .await
        .unwrap();
    }
}
