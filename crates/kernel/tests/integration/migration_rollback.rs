//! Lùi database về các migration của một bản trước: kế hoạch (chạy thử, không đổi gì)
//! nêu đúng bước và dữ liệu sẽ mất; lùi thật gỡ đúng các bước đó, ngược thứ tự; từ chối khi phải bỏ qua một migration
//! giữa chừng hay gặp migration khai không lùi được. Cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::host::migration::{DryRunLimits, LostData, rollback, rollback_plan};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan, Table};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestDatabase, schema_snapshot_where};
use sea_orm::ConnectionTrait;

struct CreateTable(&'static str, &'static str);

impl autoxide_kernel::migration::Migration for CreateTable {
    fn name(&self) -> &'static str {
        self.0
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new(self.1).column(schema::pk_uuid("id")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(self.1);
    }
}

struct AddColumn;

impl autoxide_kernel::migration::Migration for AddColumn {
    fn name(&self) -> &'static str {
        "m0002_add_title"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("shop_item").add_column(schema::string_null("title")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("shop_item").drop_column("title"));
    }
}

/// `down` xoá mọi dòng hàng (bảng giữ lại): phải tính là mất dữ liệu.
struct Purge;

impl autoxide_kernel::migration::Migration for Purge {
    fn name(&self) -> &'static str {
        "m0004_purge_on_down"
    }

    fn up(&self, _plan: &mut Plan) {}

    fn down(&self, plan: &mut Plan) {
        plan.sql("DELETE FROM shop_item");
    }
}

/// Bước thu hẹp: khai không lùi được.
struct Contract;

impl autoxide_kernel::migration::Migration for Contract {
    fn name(&self) -> &'static str {
        "m0005_contract"
    }

    fn up(&self, _plan: &mut Plan) {}

    fn down(&self, _plan: &mut Plan) {}

    fn irreversible(&self) -> bool {
        true
    }
}

fn migrator(with_contract: bool) -> Migrator {
    let mut shop: Vec<Box<dyn Migration>> = vec![
        Box::new(CreateTable("m0001_create_item", "shop_item")),
        Box::new(AddColumn),
        Box::new(CreateTable("m0003_create_order", "shop_order")),
        Box::new(Purge),
    ];
    if with_contract {
        shop.push(Box::new(Contract));
    }
    Migrator::new(vec![
        ModuleMigrations::new("shop", shop),
        ModuleMigrations::new("tags", vec![Box::new(CreateTable("m0001_create_tag", "tags_tag"))]),
    ])
    .unwrap()
}

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

async fn run(database: &Database, sql: &str) {
    let backend = database.write().get_database_backend();
    database
        .write()
        .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
}

/// Số thư mục bản sao của chạy thử còn sót cạnh file SQLite (Postgres: 0).
fn copies_left(test: &TestDatabase) -> usize {
    let Some(rest) = test.url().strip_prefix("sqlite://") else {
        return 0;
    };
    let file = std::path::Path::new(rest.split('?').next().unwrap());
    std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .filter(|entry| {
            entry.as_ref().unwrap().file_name().to_string_lossy().starts_with(".autoxide-rollback-")
        })
        .count()
}

/// Bản đích chỉ có `shop/m0001` và `tags/m0001`.
fn target(module: &str, name: &str) -> bool {
    matches!((module, name), ("shop", "m0001_create_item") | ("tags", "m0001_create_tag"))
}

#[tokio::test]
async fn ke_hoach_neu_buoc_va_du_lieu_mat_roi_lui_that() {
    TestDatabase::run(async |test| {
        let db = connect(test).await;
        let migrator = migrator(false);
        migrator.up(&db).await.unwrap();
        // Hai dòng hàng, một có `title`; một đơn hàng.
        run(&db, "INSERT INTO shop_item (id, title) VALUES ('00000000-0000-7000-8000-000000000001', 'a')").await;
        run(&db, "INSERT INTO shop_item (id) VALUES ('00000000-0000-7000-8000-000000000002')").await;
        run(&db, "INSERT INTO shop_order (id) VALUES ('00000000-0000-7000-8000-000000000003')").await;

        let plan = rollback_plan(&migrator, &db, &target, DryRunLimits::default()).await.unwrap();
        let steps: Vec<String> = plan.steps.iter().map(|step| format!("{}/{}", step.module, step.name)).collect();
        assert_eq!(steps, ["shop/m0004_purge_on_down", "shop/m0003_create_order", "shop/m0002_add_title"]);
        let mut loss = plan.data_loss.clone();
        loss.sort_by(|a, b| a.table.cmp(&b.table));
        let shown: Vec<(&str, Option<&str>, u64, bool)> = loss
            .iter()
            .map(|lost: &LostData| (lost.table.as_str(), lost.column.as_deref(), lost.rows, lost.dropped))
            .collect();
        // Cột `title`: một giá trị khác NULL; `down` của m0004 xoá hai dòng hàng (bảng giữ lại); bảng đơn bị bỏ.
        assert_eq!(
            shown,
            [("shop_item", Some("title"), 1, false), ("shop_item", None, 2, false), ("shop_order", None, 1, true)]
        );
        assert_eq!(plan.lost_rows(), 4);
        // SQLite: bản sao của chạy thử nằm trong thư mục riêng cạnh file database và đã bị xoá.
        assert_eq!(copies_left(test), 0);
        // Chạy thử không đổi gì.
        assert!(migrator.pending(&db).await.unwrap().is_empty());
        assert!(has_table(&db, "shop_order").await);

        let reverted = rollback(&migrator, &db, &target).await.unwrap();
        assert_eq!(reverted.len(), 3);
        let pending: Vec<String> = migrator.pending(&db).await.unwrap().into_iter().map(|state| state.name).collect();
        assert_eq!(pending, ["m0002_add_title", "m0003_create_order", "m0004_purge_on_down"]);
        assert!(!has_table(&db, "shop_order").await);
        // Lùi rồi tiến lại được.
        migrator.up(&db).await.unwrap();
        assert!(rollback_plan(&migrator, &db, &|_, _| true, DryRunLimits::default()).await.unwrap().steps.is_empty());
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_choi_khi_bo_giua_chung_hay_khong_lui_duoc() {
    TestDatabase::run(async |test| {
        let db = connect(test).await;
        let migrator = migrator(true);
        migrator.up(&db).await.unwrap();

        let error = rollback_plan(&migrator, &db, &target, DryRunLimits::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("`m0005_contract` cannot be reverted"), "{error}");
        assert!(error.contains("restore the backup"), "{error}");

        // Giữ m0003 mà bỏ m0002 chạy trước nó: không đạt được bằng cách gỡ các migration mới nhất.
        let gap = |module: &str, name: &str| module != "shop" || name != "m0002_add_title";
        let error = rollback_plan(&migrator, &db, &gap, DryRunLimits::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("keeps `m0005_contract` but not `m0002_add_title`"), "{error}");
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Module `seal`: m0001 tạo bảng có unique index trên `v`; m0002 bỏ index đó (`down` tạo lại); upgrade `u0001` (sau
// m0002) làm mọi `v` trùng nhau, `down` trả lại giá trị riêng. Như `webhooks`: `m0007` mở rộng cột, `u0001` mã hoá
// secret (dài hơn), `down` của `m0007` chỉ chạy được khi `u0001` đã lùi.
struct SealTable;

impl autoxide_kernel::migration::Migration for SealTable {
    fn name(&self) -> &'static str {
        "m0001_create_seal"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("seal_t").column(schema::pk_uuid("id")).column(schema::string_len("v", 64)),
        );
        plan.create_index(Index::unique("seal_t_v_unique").on("seal_t", ["v"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("seal_t");
    }
}

struct LooseIndex;

impl autoxide_kernel::migration::Migration for LooseIndex {
    fn name(&self) -> &'static str {
        "m0002_loose"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index("seal_t_v_unique", "seal_t");
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(Index::unique("seal_t_v_unique").on("seal_t", ["v"]));
    }
}

struct Blur;

#[async_trait::async_trait]
impl autoxide_kernel::migration::DataUpgrade for Blur {
    fn name(&self) -> &'static str {
        "u0001_blur"
    }

    fn after(&self) -> &'static str {
        "m0002_loose"
    }

    async fn up(
        &self,
        context: &autoxide_kernel::migration::UpgradeContext,
    ) -> Result<(), autoxide_kernel::error::Error> {
        run(context.database(), "UPDATE seal_t SET v = 'same'").await;
        Ok(())
    }

    async fn down(
        &self,
        context: &autoxide_kernel::migration::UpgradeContext,
    ) -> Result<(), autoxide_kernel::error::Error> {
        run(context.database(), "UPDATE seal_t SET v = CAST(id AS TEXT)").await;
        Ok(())
    }
}

/// `down` schema cần một data upgrade đã lùi trước (chạy thử không chạy data upgrade): chạy thử không hỏng mà ghi bước
/// đó là "không đo được"; lùi thật chạy data upgrade trước nên `down` thành công (ma trận nâng cấp: `rollback --to
/// 0.14.0` từng hỏng ở `webhooks/m0007_widen_secret` trên Postgres).
#[tokio::test]
async fn chay_thu_khong_do_duoc_buoc_can_data_upgrade_lui_truoc() {
    TestDatabase::run(async |test| {
        let db = connect(test).await;
        let migrator = Migrator::new(vec![
            ModuleMigrations::new("seal", vec![Box::new(SealTable), Box::new(LooseIndex)])
                .with_upgrades(vec![Box::new(Blur)]),
        ])
        .unwrap();
        migrator.up(&db).await.unwrap();
        run(&db, "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000001', 'a')")
            .await;
        run(&db, "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000002', 'b')")
            .await;
        run(&db, "UPDATE seal_t SET v = 'same'").await;
        let keep = |module: &str, name: &str| module == "seal" && name == "m0001_create_seal";

        let plan = rollback_plan(&migrator, &db, &keep, DryRunLimits::default()).await.unwrap();
        let steps: Vec<String> = plan.steps.iter().map(|step| step.name.clone()).collect();
        assert_eq!(steps, ["u0001_blur", "m0002_loose"]);
        let unmeasured: Vec<&str> = plan.unmeasured.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(unmeasured, ["m0002_loose"]);
        assert!(migrator.pending(&db).await.unwrap().is_empty(), "chạy thử không đổi gì");

        let reverted = rollback(&migrator, &db, &keep).await.unwrap();
        assert_eq!(reverted.len(), 2);
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}

// `seal` + m0003 bỏ lại unique index sau upgrade: `down` của m0003 (mới hơn, KHÔNG phải migration mà upgrade chạy sau)
// hỏng vì dữ liệu trùng của chính người dùng → chạy thử vẫn từ chối.
struct LooseAgain;

impl autoxide_kernel::migration::Migration for LooseAgain {
    fn name(&self) -> &'static str {
        "m0003_loose_again"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(Index::new("seal_t_v_again").on("seal_t", ["id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("seal_t_v_again", "seal_t");
        plan.create_index(Index::unique("seal_t_v_unique2").on("seal_t", ["v"]));
    }
}

/// Lỗi dữ liệu ở `down` KHÔNG phải migration mà data upgrade chạy sau: vẫn từ chối (không thành "không đo được"); và
/// khi bước đúng chỗ không đo được, mọi bước cũ hơn của module cũng ghi "không đo được" (không chạy).
#[tokio::test]
async fn chi_buoc_after_moi_thanh_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let db = connect(test).await;
        let migrator = Migrator::new(vec![
            ModuleMigrations::new(
                "seal",
                vec![Box::new(SealTable), Box::new(LooseIndex), Box::new(LooseAgain)],
            )
            .with_upgrades(vec![Box::new(Blur)]),
        ])
        .unwrap();
        migrator.up(&db).await.unwrap();
        run(
            &db,
            "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000001', 'same')",
        )
        .await;
        run(
            &db,
            "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000002', 'same')",
        )
        .await;
        // Lùi cả m0003: `down` của nó hỏng vì dữ liệu nhưng không phải bước `after` → từ chối.
        let keep_base = |module: &str, name: &str| module == "seal" && name == "m0001_create_seal";
        let refused = rollback_plan(&migrator, &db, &keep_base, DryRunLimits::default()).await;
        assert!(refused.is_err(), "{refused:?}");
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Bước `after` không đo được: mọi bước cũ hơn của module (ở đây `m0001`, lùi về rỗng) cũng "không đo được" và không
/// chạy trên schema sai.
#[tokio::test]
async fn buoc_cu_hon_cua_module_bi_chan_cung_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let db = connect(test).await;
        let migrator = Migrator::new(vec![
            ModuleMigrations::new("seal", vec![Box::new(SealTable), Box::new(LooseIndex)])
                .with_upgrades(vec![Box::new(Blur)]),
        ])
        .unwrap();
        migrator.up(&db).await.unwrap();
        run(
            &db,
            "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000001', 'same')",
        )
        .await;
        run(
            &db,
            "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000002', 'same')",
        )
        .await;
        let plan =
            rollback_plan(&migrator, &db, &|_, _| false, DryRunLimits::default()).await.unwrap();
        let unmeasured: Vec<&str> = plan.unmeasured.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(unmeasured, ["m0002_loose", "m0001_create_seal"]);
        // `m0001` không chạy trong chạy thử: bảng của nó không bị tính là mất.
        assert!(plan.data_loss.iter().all(|lost| lost.table != "seal_t"), "{:?}", plan.data_loss);
        assert!(migrator.pending(&db).await.unwrap().is_empty(), "chạy thử không đổi gì");
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}

async fn has_table(database: &Database, table: &str) -> bool {
    !schema_snapshot_where(database, |name| name == table).await.unwrap().tables.is_empty()
}

/// Như `LooseIndex`, nhưng `down` tạo lại unique index bằng một bước dữ liệu (SQL viết tay): bước đó hỏng vì dữ liệu
/// trùng, và mã lỗi của database (vi phạm unique) phải còn thấy được để chạy thử gọi đúng tên "không đo được".
struct LooseIndexByStep;

impl autoxide_kernel::migration::Migration for LooseIndexByStep {
    fn name(&self) -> &'static str {
        "m0002_loose"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index("seal_t_v_unique", "seal_t");
    }

    fn down(&self, plan: &mut Plan) {
        plan.data(RecreateIndex);
    }
}

struct RecreateIndex;

#[async_trait::async_trait]
impl autoxide_kernel::migration::DataStep for RecreateIndex {
    async fn run(
        &self,
        db: &autoxide_kernel::db::MigrationDb<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        db.sql("CREATE UNIQUE INDEX seal_t_v_unique ON seal_t (v)").execute().await?;
        Ok(())
    }
}

#[tokio::test]
async fn buoc_du_lieu_hong_vi_du_lieu_van_duoc_chay_thu_ghi_la_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let db = connect(test).await;
        let migrator = Migrator::new(vec![
            ModuleMigrations::new("seal", vec![Box::new(SealTable), Box::new(LooseIndexByStep)])
                .with_upgrades(vec![Box::new(Blur)]),
        ])
        .unwrap();
        migrator.up(&db).await.unwrap();
        run(&db, "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000001', 'a')")
            .await;
        run(&db, "INSERT INTO seal_t (id, v) VALUES ('00000000-0000-7000-8000-000000000002', 'b')")
            .await;
        run(&db, "UPDATE seal_t SET v = 'same'").await;
        let keep = |module: &str, name: &str| module == "seal" && name == "m0001_create_seal";

        // Chạy thử không chạy data upgrade nên dữ liệu vẫn trùng: bước dữ liệu hỏng vì ràng buộc, không phải vì
        // schema — kế hoạch vẫn lập được, bước đó ghi là "không đo được".
        let plan = rollback_plan(&migrator, &db, &keep, DryRunLimits::default()).await.unwrap();
        let unmeasured: Vec<&str> = plan.unmeasured.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(unmeasured, ["m0002_loose"]);
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}
