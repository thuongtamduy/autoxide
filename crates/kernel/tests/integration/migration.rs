//! Migration theo module phải chạy giống nhau trên SQLite và Postgres. Gate chạy
//! file này trên cả hai.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
// Clippy chỉ tự miễn cho hàm `#[test]`, không miễn cho hàm phụ, nên khai ở đây.
// Trong `src/` thì KHÔNG được khai dòng này (`cargo xtask check` chặn).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::{MigrationState, Migrator};
use autoxide_testkit::{TestDatabase, schema_snapshot_where};

/// Migration tạo một bảng chỉ có cột `id`; `down` xoá bảng đó.
struct CreateTable {
    name: &'static str,
    table: &'static str,
}

impl Migration for CreateTable {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new(self.table).column(schema::pk_uuid("id")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(self.table);
    }
}

/// Migration tạo được một bảng rồi hỏng.
struct FailsHalfway;

impl Migration for FailsHalfway {
    fn name(&self) -> &'static str {
        "m0001_fails_halfway"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new("broken_partial").column(schema::pk_uuid("id")));
        plan.data(Fail);
    }

    fn down(&self, _plan: &mut Plan) {}
}

/// Bước dữ liệu luôn hỏng.
struct Fail;

#[async_trait::async_trait]
impl DataStep for Fail {
    async fn run(&self, _db: &MigrationDb<'_>) -> Result<(), Error> {
        Err(Error::internal("deliberate failure"))
    }
}

fn notes() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateTable { name: "m0001_create_note", table: "notes_note" }),
        Box::new(CreateTable { name: "m0002_create_draft", table: "notes_draft" }),
    ]
}

fn notes_first_only() -> Vec<Box<dyn Migration>> {
    vec![Box::new(CreateTable { name: "m0001_create_note", table: "notes_note" })]
}

fn tags() -> Vec<Box<dyn Migration>> {
    vec![Box::new(CreateTable { name: "m0001_create_tag", table: "tags_tag" })]
}

fn broken() -> Vec<Box<dyn Migration>> {
    vec![Box::new(FailsHalfway)]
}

fn migrator() -> Migrator {
    Migrator::new(vec![
        ModuleMigrations::new("notes", notes()),
        ModuleMigrations::new("tags", tags()),
    ])
    .unwrap()
}

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

async fn has_table(database: &Database, table: &str) -> bool {
    !schema_snapshot_where(database, |name| name == table).await.unwrap().tables.is_empty()
}

/// Rút gọn danh sách trạng thái thành `["module/tên", …]` để so sánh cho gọn.
fn names(states: &[MigrationState]) -> Vec<String> {
    states.iter().map(|state| format!("{}/{}", state.module, state.name)).collect()
}

const ALL: [&str; 3] =
    ["notes/m0001_create_note", "notes/m0002_create_draft", "tags/m0001_create_tag"];

#[tokio::test]
async fn status_tren_database_trong_khong_tao_gi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;

        let status = migrator().status(&db).await.unwrap();

        assert_eq!(names(&status), ALL);
        assert!(status.iter().all(|state| !state.applied));
        // Xem trạng thái là việc chỉ đọc: không được tạo cả bảng lịch sử.
        assert!(!has_table(&db, "notes_migrations").await);
        assert!(!has_table(&db, "tags_migrations").await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn up_ap_dung_moi_migration_con_thieu_cua_moi_module() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let migrator = migrator();

        let applied = migrator.up(&db).await.unwrap();

        assert_eq!(names(&applied), ALL);
        assert!(migrator.status(&db).await.unwrap().iter().all(|state| state.applied));
        assert!(migrator.pending(&db).await.unwrap().is_empty());
        for table in
            ["notes_note", "notes_draft", "tags_tag", "notes_migrations", "tags_migrations"]
        {
            assert!(has_table(&db, table).await, "{table}");
        }

        // Chạy lại không làm gì và không lỗi.
        assert!(migrator.up(&db).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn down_chi_go_migration_cua_mot_module() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let migrator = migrator();
        migrator.up(&db).await.unwrap();

        let reverted = migrator.down(&db, "notes", 1).await.unwrap();

        assert_eq!(names(&reverted), ["notes/m0002_create_draft"]);
        assert!(!has_table(&db, "notes_draft").await);
        assert!(has_table(&db, "notes_note").await);
        assert!(has_table(&db, "tags_tag").await);
        assert_eq!(names(&migrator.pending(&db).await.unwrap()), ["notes/m0002_create_draft"]);

        // Xin gỡ nhiều hơn số đang có thì gỡ hết phần còn lại, mới nhất trước.
        let reverted = migrator.down(&db, "notes", 5).await.unwrap();
        assert_eq!(names(&reverted), ["notes/m0001_create_note"]);
        assert!(!has_table(&db, "notes_note").await);
        assert!(migrator.down(&db, "notes", 1).await.unwrap().is_empty());
        // Module khác không bị đụng.
        assert!(has_table(&db, "tags_tag").await);

        // Lên lại được sau khi đã xuống.
        let applied = migrator.up(&db).await.unwrap();
        assert_eq!(names(&applied), ["notes/m0001_create_note", "notes/m0002_create_draft"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn migration_hong_giua_chung_khong_de_lai_gi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let migrator = Migrator::new(vec![
            ModuleMigrations::new("tags", tags()),
            ModuleMigrations::new("broken", broken()),
        ])
        .unwrap();

        let error = migrator.up(&db).await.unwrap_err();
        assert!(!error.is_from_newer_program(), "migration hỏng không phải database mới hơn");
        let error = error.to_string();

        assert!(error.contains("module `broken`: cannot apply migrations"), "{error}");
        assert!(error.contains("deliberate failure"), "{error}");
        // Bảng tạo dở trong migration hỏng đã bị rollback — trên cả hai database.
        assert!(!has_table(&db, "broken_partial").await);
        // Migration hỏng vẫn ở trạng thái chưa áp dụng; module đứng trước đã xong.
        assert_eq!(names(&migrator.pending(&db).await.unwrap()), ["broken/m0001_fails_halfway"]);
        assert!(has_table(&db, "tags_tag").await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn down_module_khong_ton_tai_thi_bao_ro() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;

        let error = migrator().down(&db, "nope", 1).await.unwrap_err().to_string();

        assert_eq!(error, "migration: unknown module `nope`; modules with migrations (turned-off modules included): notes, tags");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn migration_da_ap_dung_ma_mat_khoi_code_la_loi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        migrator().up(&db).await.unwrap();

        // Bản code "cũ hơn database": thiếu migration thứ hai đã được áp dụng.
        let older =
            Migrator::new(vec![ModuleMigrations::new("notes", notes_first_only())]).unwrap();
        let error = older.status(&db).await.unwrap_err();
        let text = error.to_string();
        assert!(text.contains("module `notes`"), "{text}");
        assert!(text.contains("m0002_create_draft"), "{text}");
        assert!(text.contains("rollback --to"), "nêu cách sửa: {text}");

        // Kiểu lỗi riêng: người gọi phân biệt được với migration hỏng.
        let newer = error.database_newer().expect("database mới hơn chương trình");
        assert_eq!(newer.module(), "notes");
        assert_eq!(newer.migrations(), ["m0002_create_draft"]);
        assert_eq!(newer.error().code(), "kernel.database_newer");
        for older_call in [older.pending(&db).await.unwrap_err(), older.up(&db).await.unwrap_err()]
        {
            assert!(older_call.is_from_newer_program(), "{older_call}");
        }
    })
    .await
    .unwrap();
}

/// `helper_tables` cho module mới: bảng event và job tạo được, đúng luật đa khách (`tenant_id`
/// đứng đầu mọi khoá và index), ghi được event, và gỡ xuống được — trên cả hai database.
#[tokio::test]
async fn helper_tables_tao_bang_event_va_job_dung_luat() {
    use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
    const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let migrator = Migrator::new(vec![ModuleMigrations::new(
            "demo",
            vec![autoxide_testkit::migration(
                "m0001_create_demo",
                |plan| helper_tables(plan, "demo", HELPERS),
                |plan| drop_helper_tables(plan, "demo", HELPERS),
            )],
        )])
        .unwrap();

        let applied = migrator.up(&db).await.unwrap();
        // Sau migration tạo bảng phụ, kernel thêm nâng cấp bảng phụ của mình (`h…`), ghi vào lịch sử của module.
        let names: Vec<&str> = applied.iter().map(|state| state.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "m0001_create_demo",
                "h0001_jobs_dead_letter_idx",
                "h0002_events_request_origin",
                "h0003_jobs_hidden",
                "h0004_events_via_mcp"
            ]
        );
        assert!(has_table(&db, "demo_events").await);
        assert!(has_table(&db, "demo_jobs").await);
        let snapshot = autoxide_testkit::schema_snapshot(&db).await.unwrap();
        assert_eq!(
            autoxide_testkit::schema_tenancy_violations(&snapshot, &[]),
            Vec::<String>::new()
        );

        migrator.down(&db, "demo", 5).await.unwrap();
        assert!(!has_table(&db, "demo_events").await);
        assert!(!has_table(&db, "demo_jobs").await);
    })
    .await
    .unwrap();
}

/// `where_installed_modules`: đúng các module chỉ áp nơi đã cài (module tắt), theo thứ tự đăng ký — dành cho khoá bộ
/// nhớ đệm database mẫu của test kit.
#[test]
fn liet_ke_module_chi_ap_noi_da_cai() {
    let migrator = Migrator::new(vec![
        ModuleMigrations::new("notes", notes()),
        ModuleMigrations::new("tags", tags()).where_installed(),
    ])
    .unwrap();
    assert_eq!(migrator.where_installed_modules(), ["tags"]);
    assert!(self::migrator().where_installed_modules().is_empty());
}

/// Migration bỏ một bảng, từ chối khi bảng `rooms_old` còn dòng.
struct DropOld;

impl Migration for DropOld {
    fn name(&self) -> &'static str {
        "m0002_drop_old"
    }

    fn refuse(&self) -> Option<Box<dyn DataStep>> {
        Some(Box::new(OldIsEmpty))
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_table("rooms_old");
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_table(Table::new("rooms_old").column(schema::pk_uuid("id")));
    }
}

struct OldIsEmpty;

#[async_trait::async_trait]
impl DataStep for OldIsEmpty {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let left: Vec<(uuid::Uuid,)> = db.sql("SELECT id FROM rooms_old").all().await?;
        if left.is_empty() { Ok(()) } else { Err(Error::internal("empty rooms_old first")) }
    }
}

/// Module đăng ký sau từ chối nâng cấp thì module đăng ký trước cũng chưa đổi gì: bản cũ vẫn mở được database. Bảng mà
/// phần kiểm đọc chưa có (cài mới) thì chỉ kiểm ở đúng chỗ của migration.
#[tokio::test]
async fn tu_choi_truoc_khi_doi_bat_ky_module_nao() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let old: Vec<Box<dyn Migration>> =
            vec![Box::new(CreateTable { name: "m0001_create_old", table: "rooms_old" })];
        let mut first = notes();
        first.truncate(1);
        let before =
            vec![ModuleMigrations::new("notes", first), ModuleMigrations::new("rooms", old)];
        Migrator::new(before).unwrap().up(&database).await.unwrap();
        let run = async |sql: &str| {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            write.sql(sql).bind("id", uuid::Uuid::from_u128(1)).execute().await.unwrap();
            write.commit().await.unwrap();
        };
        run("INSERT INTO rooms_old (id) VALUES (:id)").await;

        let rooms = || -> Vec<Box<dyn Migration>> {
            vec![
                Box::new(CreateTable { name: "m0001_create_old", table: "rooms_old" }),
                Box::new(DropOld),
            ]
        };
        let after = || {
            let sets = vec![
                ModuleMigrations::new("notes", notes()),
                ModuleMigrations::new("rooms", rooms()),
            ];
            Migrator::new(sets).unwrap()
        };
        let error = after().up(&database).await.unwrap_err().to_string();
        assert!(error.contains("`rooms`") && error.contains("empty rooms_old first"), "{error}");
        let names = |states: &[MigrationState]| {
            states.iter().map(|state| state.name.clone()).collect::<Vec<_>>()
        };
        let pending = after().pending(&database).await.unwrap();
        assert_eq!(names(&pending), ["m0002_create_draft", "m0002_drop_old"], "nothing changed");

        run("DELETE FROM rooms_old WHERE id = :id").await;
        let done = after().up(&database).await.unwrap();
        assert_eq!(names(&done), ["m0002_create_draft", "m0002_drop_old"]);
    })
    .await
    .unwrap();
    // Cài mới: chưa có bảng nào, phần kiểm không chạy sớm.
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let create = CreateTable { name: "m0001_create_old", table: "rooms_old" };
        let rooms: Vec<Box<dyn Migration>> = vec![Box::new(create), Box::new(DropOld)];
        let migrator = Migrator::new(vec![ModuleMigrations::new("rooms", rooms)]).unwrap();
        assert_eq!(migrator.up(&database).await.unwrap().len(), 2);
    })
    .await
    .unwrap();
}

/// Migration có phần kiểm KHÔNG đứng đầu danh sách chờ (nâng
/// thẳng từ bản cũ hơn bản ngay trước) thì phần kiểm vẫn phải chạy trước khi module nào đổi gì.
#[tokio::test]
async fn phan_kiem_khong_dung_dau_van_chay_truoc() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let create = || -> Box<dyn Migration> {
            Box::new(CreateTable { name: "m0001_create_old", table: "rooms_old" })
        };
        let mut first = notes();
        first.truncate(1);
        let before = vec![
            ModuleMigrations::new("notes", first),
            ModuleMigrations::new("rooms", vec![create()]),
        ];
        Migrator::new(before).unwrap().up(&database).await.unwrap();
        {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            let insert = write.sql("INSERT INTO rooms_old (id) VALUES (:id)");
            insert.bind("id", uuid::Uuid::from_u128(1)).execute().await.unwrap();
            write.commit().await.unwrap();
        }
        // `m0001a_between` là migration của một bản ở giữa: nó, không phải `m0002_drop_old`, là cái chờ đầu tiên.
        let between = CreateTable { name: "m0001a_between", table: "rooms_between" };
        let rooms: Vec<Box<dyn Migration>> = vec![create(), Box::new(between), Box::new(DropOld)];
        let sets =
            vec![ModuleMigrations::new("notes", notes()), ModuleMigrations::new("rooms", rooms)];
        let after = Migrator::new(sets).unwrap();
        after.up(&database).await.unwrap_err();
        let pending = after.pending(&database).await.unwrap();
        let names: Vec<_> = pending.iter().map(|state| state.name.clone()).collect();
        assert_eq!(names, ["m0002_create_draft", "m0001a_between", "m0002_drop_old"]);
    })
    .await
    .unwrap();
}

/// Lần cài bị ngắt giữa chừng (module đang làm dở, module sau chưa có gì) và module mới bật bị ngắt (module trước đã đủ)
/// chạy lại là làm tiếp: không bị coi là database của bản cũ.
#[tokio::test]
async fn cai_do_bi_ngat_thi_chay_tiep_duoc() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let rooms = || -> Vec<Box<dyn Migration>> {
            vec![
                Box::new(CreateTable { name: "m0001_create_old", table: "rooms_old" }),
                Box::new(CreateTable { name: "m0001a_between", table: "rooms_between" }),
                Box::new(DropOld),
            ]
        };
        let all = || {
            Migrator::new(vec![
                ModuleMigrations::new("rooms", rooms()),
                ModuleMigrations::new("notes", notes()),
            ])
            .unwrap()
        };
        // Ngắt ngay sau migration đầu tiên của module đầu tiên.
        let first = |module: &str, name: &str| module == "rooms" && name == "m0001_create_old";
        all().up_where(&database, &first).await.unwrap();
        all().up(&database).await.unwrap();
        assert!(all().pending(&database).await.unwrap().is_empty());

        // Module mới bật sau khi các module khác đã đủ.
        all().down(&database, "rooms", 3).await.unwrap();
        let later = || {
            Migrator::new(vec![
                ModuleMigrations::new("notes", notes()),
                ModuleMigrations::new("rooms", rooms()),
            ])
            .unwrap()
        };
        later().up_where(&database, &first).await.unwrap();
        later().up(&database).await.unwrap();
        assert!(later().pending(&database).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
