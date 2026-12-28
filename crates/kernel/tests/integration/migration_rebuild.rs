//! `Plan::rebuild_table`: dựng lại bảng cha mà dòng của bảng con (CASCADE, SET NULL, RESTRICT, tự trỏ) còn nguyên, trên
//! cả SQLite và Postgres; hỏng giữa chừng (lỗi, panic) thì không đổi gì và kết nối ghi vẫn kiểm foreign key; lùi bản
//! (đo thử rồi lùi thật) qua một `down` dựng lại bảng.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::{ConfigReader, DatabaseBackend};
use autoxide_kernel::database::Database;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::host::migration::{DryRunLimits, rollback, rollback_plan};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestDatabase, all_tenants};
use sea_orm::ConnectionTrait as _;

pub(crate) type Steps = fn(&mut Plan);

/// Migration dựng từ hai hàm.
pub(crate) struct Step(pub(crate) &'static str, pub(crate) Steps, pub(crate) Steps);

impl Migration for Step {
    fn name(&self) -> &'static str {
        self.0
    }

    fn up(&self, plan: &mut Plan) {
        (self.1)(plan);
    }

    fn down(&self, plan: &mut Plan) {
        (self.2)(plan);
    }
}

pub(crate) fn nothing(_plan: &mut Plan) {}

/// Bảng cha; `title` nhận NULL hay không, `code` có hay không tuỳ bản.
fn parent(title: schema::Column, code: bool) -> Table {
    let table = Table::new("reb_parent").column(schema::integer("id").primary_key()).column(title);
    let table = if code { table.column(schema::string_len_null("code", 20)) } else { table };
    table.column(schema::integer_null("upper_id")).foreign_key(
        ForeignKey::new("reb_parent_upper_fk")
            .from("reb_parent", ["upper_id"])
            .to("reb_parent", ["id"])
            .on_delete(ForeignKeyAction::Cascade),
    )
}

fn child(plan: &mut Plan, name: &str, action: ForeignKeyAction) {
    plan.create_table(
        Table::new(name)
            .column(schema::integer("id").primary_key())
            .column(schema::integer_null("parent_id"))
            .foreign_key(
                ForeignKey::new(format!("{name}_fk"))
                    .from(name, ["parent_id"])
                    .to("reb_parent", ["id"])
                    .on_delete(action),
            ),
    );
    plan.sql(format!("INSERT INTO {name} (id, parent_id) VALUES (1, 1), (2, 2), (3, NULL)"));
}

fn create(plan: &mut Plan) {
    plan.create_table(parent(schema::string_len("title", 50), true))
        .create_index(Index::unique("reb_parent_title_idx").on("reb_parent", ["title"]))
        .sql("INSERT INTO reb_parent (id, title, code) VALUES (1, 'one', 'a')")
        .sql("INSERT INTO reb_parent (id, title, upper_id) VALUES (2, 'two', 1)");
    child(plan, "reb_cascade", ForeignKeyAction::Cascade);
    child(plan, "reb_null", ForeignKeyAction::SetNull);
    child(plan, "reb_restrict", ForeignKeyAction::Restrict);
}

fn drop_all(plan: &mut Plan) {
    for table in ["reb_cascade", "reb_null", "reb_restrict", "reb_parent"] {
        plan.drop_table(table);
    }
}

fn loosen(plan: &mut Plan) {
    plan.rebuild_table(Rebuild::to(parent(schema::string_len_null("title", 80), true)));
}

fn tighten(plan: &mut Plan) {
    plan.rebuild_table(Rebuild::to(parent(schema::string_len("title", 50), true)));
}

const CREATE: Step = Step("m0001_create", create, drop_all);
const LOOSEN: Step = Step("m0002_loosen_title", loosen, tighten);

pub(crate) fn migrator(steps: Vec<Step>) -> Migrator {
    let steps = steps.into_iter().map(|step| Box::new(step) as Box<dyn Migration>).collect();
    Migrator::new(vec![ModuleMigrations::new("reb", steps)]).unwrap()
}

pub(crate) async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

async fn links(database: &Database, table: &str) -> Vec<(i32, Option<i32>)> {
    let column = if table == "reb_parent" { "upper_id" } else { "parent_id" };
    let sql = format!("SELECT id, {column} FROM {table} ORDER BY id");
    all_tenants(database).read().sql(&sql).all().await.unwrap()
}

async fn count(database: &Database, sql: &str) -> i64 {
    all_tenants(database).read().sql(sql).all::<(i64,)>().await.unwrap()[0].0
}

/// Mọi dòng còn nguyên như lúc `create`.
async fn assert_rows_intact(database: &Database) {
    assert_eq!(links(database, "reb_parent").await, [(1, None), (2, Some(1))]);
    for table in ["reb_cascade", "reb_null", "reb_restrict"] {
        assert_eq!(
            links(database, table).await,
            [(1, Some(1)), (2, Some(2)), (3, None)],
            "{table}"
        );
    }
}

/// Foreign key của ba bảng con vẫn trỏ vào `reb_parent` và kết nối ghi vẫn kiểm chúng.
async fn assert_foreign_keys_enforced(database: &Database) {
    let write = database.write();
    for table in ["reb_cascade", "reb_null", "reb_restrict"] {
        let orphan = format!("INSERT INTO {table} (id, parent_id) VALUES (9, 99)");
        assert!(write.execute_unprepared(&orphan).await.is_err(), "{table}");
    }
    let orphan = "INSERT INTO reb_parent (id, title, upper_id) VALUES (9, 'nine', 99)";
    assert!(write.execute_unprepared(orphan).await.is_err());
    assert!(write.execute_unprepared("DELETE FROM reb_parent WHERE id = 1").await.is_err());
}

#[tokio::test]
async fn dung_lai_bang_cha_giu_nguyen_dong_bang_con_len_va_xuong() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let migrator = migrator(vec![CREATE, LOOSEN]);
        migrator.up(&database).await.unwrap();
        assert_rows_intact(&database).await;
        assert_foreign_keys_enforced(&database).await;
        let write = database.write();
        // Dạng mới có hiệu lực, index cũ còn (unique), không sót bảng tạm.
        let untitled = "INSERT INTO reb_parent (id, title) VALUES (3, NULL)";
        write.execute_unprepared(untitled).await.unwrap();
        let duplicate = "INSERT INTO reb_parent (id, title) VALUES (4, 'one')";
        assert!(write.execute_unprepared(duplicate).await.is_err());
        write.execute_unprepared("DELETE FROM reb_parent WHERE id = 3").await.unwrap();

        if database.backend() == DatabaseBackend::Postgres {
            // Khoá chính, foreign key, NOT NULL mang tên như bảng tạo mới, không có hậu tố số.
            let sql = "SELECT conname::text FROM pg_constraint WHERE conrelid = 'reb_parent'::regclass ORDER BY 1";
            let names = all_tenants(&database).read().sql(sql).all::<(String,)>().await.unwrap();
            let names: Vec<&str> = names.iter().map(|(name,)| name.as_str()).collect();
            assert_eq!(names, ["reb_parent_id_not_null", "reb_parent_pkey", "reb_parent_upper_fk"]);
        }

        migrator.down(&database, "reb", 1).await.unwrap();
        assert_rows_intact(&database).await;
        assert_foreign_keys_enforced(&database).await;
        assert!(database.write().execute_unprepared(untitled).await.is_err());

        // `ON DELETE` của bảng con vẫn chạy như khai: gỡ dòng `RESTRICT` rồi xoá cha.
        write.execute_unprepared("DELETE FROM reb_restrict").await.unwrap();
        write.execute_unprepared("DELETE FROM reb_parent WHERE id = 1").await.unwrap();
        assert_eq!(links(&database, "reb_parent").await, []);
        assert_eq!(links(&database, "reb_cascade").await, [(3, None)]);
        assert_eq!(links(&database, "reb_null").await, [(1, None), (2, None), (3, None)]);
        // `down` bỏ bảng cha còn chạy được như trước.
        migrator.down(&database, "reb", 1).await.unwrap();
    })
    .await
    .unwrap();
}

/// Không bảng con nào chặn việc xoá cha: dựng lại vẫn không được xoá dòng `CASCADE` hay gỡ liên kết `SET NULL` nào.
#[tokio::test]
async fn khong_co_con_restrict_thi_dong_con_van_con_nguyen() {
    let create: Steps = |plan| {
        plan.create_table(parent(schema::string_len("title", 50), true))
            .sql("INSERT INTO reb_parent (id, title) VALUES (1, 'one'), (2, 'two')");
        child(plan, "reb_cascade", ForeignKeyAction::Cascade);
        child(plan, "reb_null", ForeignKeyAction::SetNull);
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let steps = vec![Step("m0001_create", create, nothing), LOOSEN];
        migrator(steps).up(&database).await.unwrap();
        for table in ["reb_cascade", "reb_null"] {
            let expected = [(1, Some(1)), (2, Some(2)), (3, None)];
            assert_eq!(links(&database, table).await, expected, "{table}");
        }
    })
    .await
    .unwrap();
}

/// Lỗi giữa chừng, sau khi bảng đã dựng lại.
struct Fails;

#[autoxide_kernel::async_trait]
impl DataStep for Fails {
    async fn run(&self, _db: &MigrationDb<'_>) -> Result<(), Error> {
        Err(Error::internal("deliberate failure"))
    }
}

struct Panics;

#[autoxide_kernel::async_trait]
impl DataStep for Panics {
    async fn run(&self, _db: &MigrationDb<'_>) -> Result<(), Error> {
        panic!("deliberate panic")
    }
}

#[tokio::test]
async fn hong_giua_chung_thi_khong_doi_gi_va_foreign_key_van_bat() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(vec![CREATE]).up(&database).await.unwrap();

        let fails: Steps = |plan| {
            loosen(plan);
            plan.data(Fails);
        };
        let failing = migrator(vec![CREATE, Step("m0002_fails", fails, nothing)]);
        let error = failing.up(&database).await.unwrap_err().to_string();
        assert!(error.contains("deliberate failure"), "{error}");
        assert_rows_intact(&database).await;
        assert_foreign_keys_enforced(&database).await;

        // Panic trong task khác (như task của máy chủ): kết nối riêng bị bỏ cùng transaction.
        let panics: Steps = |plan| {
            loosen(plan);
            plan.data(Panics);
        };
        let (own, panicking) =
            (database.clone(), migrator(vec![CREATE, Step("m0002_panics", panics, nothing)]));
        assert!(
            tokio::spawn(async move { panicking.up(&own).await }).await.unwrap_err().is_panic()
        );
        assert_rows_intact(&database).await;
        assert_foreign_keys_enforced(&database).await;

        // Chạy lại bản đúng thì xong.
        migrator(vec![CREATE, LOOSEN]).up(&database).await.unwrap();
        assert_rows_intact(&database).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn de_lai_dong_tro_vao_cho_trong_thi_migration_bi_huy() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        // Foreign key tắt trên SQLite nên câu `DELETE` không kéo theo bảng con; Postgres thì bảng `RESTRICT` chặn nó.
        let deletes: Steps = |plan| {
            loosen(plan);
            plan.sql("DELETE FROM reb_parent WHERE id = 2");
        };
        let migrator = migrator(vec![CREATE, Step("m0002_deletes", deletes, nothing)]);
        let error = migrator.up(&database).await.unwrap_err().to_string();
        if database.backend() == DatabaseBackend::Sqlite {
            assert!(error.contains("`reb_cascade` reference rows of `reb_parent`"), "{error}");
        }
        assert_rows_intact(&database).await;
        assert_foreign_keys_enforced(&database).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cot_bi_bo_phai_neu_ro_va_bang_phai_co_that() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let forgets: Steps = |plan| {
            plan.rebuild_table(Rebuild::to(parent(schema::string_len("title", 50), false)));
        };
        let error = migrator(vec![CREATE, Step("m0002_forgets", forgets, nothing)])
            .up(&database)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("would lose column(s) code"), "{error}");
        assert_rows_intact(&database).await;

        let missing: Steps = |plan| {
            let table = Table::new("reb_absent").column(schema::pk_uuid("id"));
            plan.rebuild_table(Rebuild::to(table));
        };
        let error = migrator(vec![CREATE, Step("m0002_missing", missing, nothing)])
            .up(&database)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("`reb_absent`: it does not exist"), "{error}");

        let drops: Steps = |plan| {
            let shape = parent(schema::string_len("title", 50), false);
            plan.rebuild_table(Rebuild::to(shape).drop_column("code"));
        };
        migrator(vec![CREATE, Step("m0002_drops", drops, nothing)]).up(&database).await.unwrap();
        assert_rows_intact(&database).await;
        let read = all_tenants(&database).read();
        assert!(read.sql("SELECT code FROM reb_parent").all::<(String,)>().await.is_err());
    })
    .await
    .unwrap();
}

/// Chỉ mục "chứa" (SQLite: bảng FTS5 trỏ theo `rowid`, cập nhật bằng trigger; Postgres: index GIN) và mọi index khác
/// còn nguyên, đúng dòng, sau khi dựng lại — kể cả khi `rowid` đã thưa vì xoá dòng.
#[tokio::test]
async fn index_va_trigger_con_nguyen_sau_khi_dung_lai() {
    use autoxide_kernel::search::{create_text_index, drop_text_index};

    fn table(note: schema::Column) -> Table {
        Table::new("reb_text")
            .column(schema::pk_uuid("id"))
            .column(schema::text("body"))
            .column(note)
    }
    let create: Steps = |plan| {
        plan.create_table(table(schema::text("note")));
        create_text_index(plan, "reb_text", "body");
        for (id, body) in [(1, "gone away"), (2, "green tea"), (3, "black coffee")] {
            plan.sql(format!(
                "INSERT INTO reb_text (id, body, note) VALUES ({}, '{body}', '')",
                uuid_literal(plan.backend(), id)
            ));
        }
        plan.sql("DELETE FROM reb_text WHERE body = 'gone away'");
    };
    let drop: Steps = |plan| {
        drop_text_index(plan, "reb_text", "body");
        plan.drop_table("reb_text");
    };
    let loosen: Steps = |plan| {
        plan.rebuild_table(Rebuild::to(table(schema::text_null("note"))));
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let migrator =
            migrator(vec![Step("m0001_text", create, drop), Step("m0002_loosen", loosen, nothing)]);
        migrator.up(&database).await.unwrap();
        let write = database.write();
        let insert = format!(
            "INSERT INTO reb_text (id, body) VALUES ({}, 'white tea')",
            uuid_literal(database.backend(), 4)
        );
        write.execute_unprepared(&insert).await.unwrap();
        match database.backend() {
            DatabaseBackend::Sqlite => {
                let bodies = all_tenants(&database)
                    .read()
                    .sql(
                        "SELECT t.body FROM reb_text_body_text m JOIN reb_text t ON t.rowid = m.rowid \
                         WHERE reb_text_body_text MATCH '\"tea\"' ORDER BY t.body",
                    )
                    .all::<(String,)>()
                    .await
                    .unwrap();
                assert_eq!(bodies, [("green tea".to_owned(),), ("white tea".to_owned(),)]);
            }
            DatabaseBackend::Postgres => {
                let sql = "SELECT COUNT(*) FROM pg_indexes WHERE tablename = 'reb_text' \
                           AND indexname IN ('reb_text_pkey', 'reb_text_body_text')";
                assert_eq!(count(&database, sql).await, 2);
            }
        }
        migrator.down(&database, "reb", 2).await.unwrap();
    })
    .await
    .unwrap();
}

fn uuid_literal(backend: DatabaseBackend, last: u8) -> String {
    match backend {
        DatabaseBackend::Sqlite => format!("X'0198a0000000700080000000000000{last:02x}'"),
        DatabaseBackend::Postgres => format!("'0198a000-0000-7000-8000-0000000000{last:02x}'"),
    }
}

/// Lùi bản qua một `down` dựng lại bảng: chạy thử (máy chủ đang chạy hay đã dừng) báo không mất gì và không đổi gì; lùi
/// thật giữ dòng của bảng con.
#[tokio::test]
async fn lui_ban_qua_down_dung_lai_bang_khong_mat_dong_nao() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let migrator = migrator(vec![CREATE, LOOSEN]);
        migrator.up(&database).await.unwrap();
        let keep = |_: &str, name: &str| name == "m0001_create";
        for limits in [DryRunLimits::default(), DryRunLimits::default().with_servers_stopped()] {
            let plan = rollback_plan(&migrator, &database, &keep, limits).await.unwrap();
            assert_eq!(plan.steps.len(), 1);
            assert_eq!(plan.data_loss, []);
            assert_eq!(plan.unmeasured, []);
            assert_rows_intact(&database).await;
            assert_foreign_keys_enforced(&database).await;
        }
        rollback(&migrator, &database, &keep).await.unwrap();
        assert_rows_intact(&database).await;
        assert_foreign_keys_enforced(&database).await;
    })
    .await
    .unwrap();
}
