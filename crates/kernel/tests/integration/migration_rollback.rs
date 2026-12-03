//! Lùi database về các migration của một bản trước: kế hoạch (chạy thử, không đổi gì)
//! nêu đúng bước và dữ liệu sẽ mất; lùi thật gỡ đúng các bước đó, ngược thứ tự; từ chối khi phải bỏ qua một migration
//! giữa chừng hay gặp migration khai không lùi được. Cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::{ConfigReader, ConfigSource, DatabaseConfig};
use autoxide_kernel::database::Database;
use autoxide_kernel::host::migration::{DryRunLimits, LostData, rollback, rollback_plan};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Migrator, ModuleMigrations};
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;

struct CreateTable(&'static str, &'static str);

impl MigrationName for CreateTable {
    fn name(&self) -> &str {
        self.0
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateTable {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(Table::create().table(self.1).col(schema::pk_uuid("id")).to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(self.1).to_owned()).await
    }
}

struct AddColumn;

impl MigrationName for AddColumn {
    fn name(&self) -> &str {
        "m0002_add_title"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AddColumn {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("shop_item")
                    .add_column(schema::string_null("title"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.alter_table(Table::alter().table("shop_item").drop_column("title").to_owned()).await
    }
}

/// `down` xoá mọi dòng hàng (bảng giữ lại): phải tính là mất dữ liệu.
struct Purge;

impl MigrationName for Purge {
    fn name(&self) -> &str {
        "m0004_purge_on_down"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Purge {
    async fn up(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared("DELETE FROM shop_item").await.map(drop)
    }
}

/// Bước thu hẹp: khai không lùi được.
struct Contract;

impl MigrationName for Contract {
    fn name(&self) -> &str {
        "m0005_contract"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Contract {
    async fn up(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }

    fn irreversible(&self) -> bool {
        true
    }
}

fn migrator(with_contract: bool) -> Migrator {
    let mut shop: Vec<Box<dyn MigrationTrait>> = vec![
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
        assert!(SchemaManager::new(db.read()).has_table("shop_order").await.unwrap());

        let reverted = rollback(&migrator, &db, &target).await.unwrap();
        assert_eq!(reverted.len(), 3);
        let pending: Vec<String> = migrator.pending(&db).await.unwrap().into_iter().map(|state| state.name).collect();
        assert_eq!(pending, ["m0002_add_title", "m0003_create_order", "m0004_purge_on_down"]);
        assert!(!SchemaManager::new(db.read()).has_table("shop_order").await.unwrap());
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

impl MigrationName for SealTable {
    fn name(&self) -> &str {
        "m0001_create_seal"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for SealTable {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("seal_t")
                    .col(schema::pk_uuid("id"))
                    .col(schema::string_len("v", 64))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("seal_t_v_unique")
                    .table("seal_t")
                    .col("v")
                    .unique()
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("seal_t").to_owned()).await
    }
}

struct LooseIndex;

impl MigrationName for LooseIndex {
    fn name(&self) -> &str {
        "m0002_loose"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for LooseIndex {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("seal_t_v_unique").table("seal_t").to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_index(
                Index::create()
                    .name("seal_t_v_unique")
                    .table("seal_t")
                    .col("v")
                    .unique()
                    .to_owned(),
            )
            .await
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

impl MigrationName for LooseAgain {
    fn name(&self) -> &str {
        "m0003_loose_again"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for LooseAgain {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_index(
                Index::create().name("seal_t_v_again").table("seal_t").col("id").to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("seal_t_v_again").table("seal_t").to_owned()).await?;
        manager
            .create_index(
                Index::create()
                    .name("seal_t_v_unique2")
                    .table("seal_t")
                    .col("v")
                    .unique()
                    .to_owned(),
            )
            .await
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
