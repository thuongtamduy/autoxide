//! `Plan::rebuild_table` với bảng không thường: cột bị bỏ mà index / trigger còn dùng, cột tự tăng, cột tính, bảng
//! `WITHOUT ROWID`, view, row level security, trigger đang tắt; và khi có bên khác cùng chạy: hai tiến trình cùng
//! migration, app đang ghi, lượt chạy bị huỷ giữa chừng.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, DatabaseBackend};
use autoxide_kernel::database::Database;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::host::migration::{DryRunLimits, MigrationLock, rollback, rollback_plan};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestDatabase, all_tenants};
use sea_orm::ConnectionTrait as _;
use tokio::sync::Notify;

use crate::migration_rebuild::{Step, Steps, connect, migrator, nothing};

const SQLITE: DatabaseBackend = DatabaseBackend::Sqlite;
const POSTGRES: DatabaseBackend = DatabaseBackend::Postgres;

/// Bảng `reb_t`: `id`, `name` (nhận NULL hay không), rồi `rest`.
fn shape(name: schema::Column, rest: Vec<schema::Column>) -> Table {
    let table = Table::new("reb_t").column(schema::integer("id").primary_key()).column(name);
    rest.into_iter().fold(table, Table::column)
}

/// Dạng mới không còn `old_code`.
fn without_code(plan: &mut Plan) {
    let table = shape(schema::text_null("name"), Vec::new());
    plan.rebuild_table(Rebuild::to(table).drop_column("old_code"));
}

fn with_code(plan: &mut Plan) {
    plan.create_table(shape(schema::text("name"), vec![schema::integer_null("old_code")]))
        .create_table(Table::new("reb_log").column(schema::integer_null("v")))
        .create_table(Table::new("reb_other").column(schema::integer("id").primary_key()))
        .sql("INSERT INTO reb_t (id, name, old_code) VALUES (1, 'a', 7)");
}

async fn apply(database: &Database, first: Steps, second: Steps) -> Result<(), String> {
    let steps = vec![Step("m0001_first", first, nothing), Step("m0002_second", second, nothing)];
    migrator(steps).up(database).await.map(drop).map_err(|error| error.to_string())
}

async fn texts(database: &Database, sql: &str) -> Vec<String> {
    let rows = all_tenants(database).read_latest().sql(sql).all::<(String,)>().await.unwrap();
    rows.into_iter().map(|(text,)| text).collect()
}

async fn write(database: &Database, sql: &str) -> Result<(), String> {
    database.write().execute_unprepared(sql).await.map(drop).map_err(|error| error.to_string())
}

/// Bỏ cột mà một partial unique index lọc theo: phải từ chối, không được tạo lại một index rỗng (mất ràng buộc unique).
/// Bỏ index trước thì xong.
#[tokio::test]
async fn bo_cot_ma_index_con_dung_thi_tu_choi() {
    let create: Steps = |plan| {
        plan.create_table(shape(schema::text("name"), Vec::new()).soft_delete())
            .create_index(Index::unique("reb_t_live").on("reb_t", ["name"]).live_only())
            .create_index(Index::new("reb_t_deleted").on("reb_t", ["deleted_at", "id"]))
            .sql("INSERT INTO reb_t (id, name) VALUES (1, 'same')");
    };
    fn drop_columns(plan: &mut Plan) {
        let table = shape(schema::text_null("name"), Vec::new());
        let rebuild = Rebuild::to(table).drop_column("deleted_at").drop_column("deleted_by");
        plan.rebuild_table(rebuild);
    }
    let drop_index_first: Steps = |plan| {
        plan.drop_index("reb_t_live", "reb_t").drop_index("reb_t_deleted", "reb_t");
        drop_columns(plan);
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let error = apply(&database, create, drop_columns).await.unwrap_err();
        assert!(error.contains("drops column(s) deleted_at, deleted_by"), "{error}");
        assert!(error.contains("index reb_t_deleted"), "{error}");
        assert!(error.contains("index reb_t_live"), "{error}");
        // Không đổi gì: ràng buộc unique vẫn chặn.
        assert!(write(&database, "INSERT INTO reb_t (id, name) VALUES (2, 'same')").await.is_err());
        assert_eq!(
            texts(&database, "SELECT name FROM reb_t WHERE deleted_at IS NULL").await,
            ["same"]
        );
        apply(&database, create, drop_index_first).await.unwrap();
        assert_eq!(texts(&database, "SELECT name FROM reb_t").await, ["same"]);
    })
    .await
    .unwrap();
}

/// Trigger nhắc cột bị bỏ — của chính bảng (lúc UPDATE) hay của bảng khác — phải lộ ra ngay lúc migration.
#[tokio::test]
async fn bo_cot_ma_trigger_con_dung_thi_tu_choi() {
    let own: Steps = |plan| {
        with_code(plan);
        plan.sql_for(
            SQLITE,
            "CREATE TRIGGER reb_own AFTER UPDATE OF name ON reb_t \
             BEGIN INSERT INTO reb_log VALUES (old.old_code); END",
        )
        .sql_for(
            POSTGRES,
            "CREATE FUNCTION reb_f() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'",
        )
        .sql_for(
            POSTGRES,
            "CREATE TRIGGER reb_own BEFORE UPDATE OF old_code ON reb_t \
             FOR EACH ROW EXECUTE FUNCTION reb_f()",
        );
    };
    let other: Steps = |plan| {
        with_code(plan);
        plan.sql_for(
            SQLITE,
            "CREATE TRIGGER reb_far AFTER INSERT ON reb_other \
             BEGIN UPDATE reb_t SET old_code = new.id; END",
        );
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let error = apply(&database, own, without_code).await.unwrap_err();
        assert!(error.contains("still use them: trigger reb_own"), "{error}");
        write(&database, "UPDATE reb_t SET name = 'b' WHERE id = 1").await.unwrap();
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let outcome = apply(&database, other, without_code).await;
        if database.backend() == SQLITE {
            let error = outcome.unwrap_err();
            assert!(error.contains("still use them: trigger reb_far"), "{error}");
        } else {
            // Trigger này chỉ có trên SQLite.
            outcome.unwrap();
        }
        write(&database, "INSERT INTO reb_other VALUES (1)").await.unwrap();
    })
    .await
    .unwrap();
}

/// View và trigger của bảng khác nhắc bảng dựng lại (không nhắc cột bị bỏ) không cản SQLite đổi tên bảng; trigger viết
/// tên bảng khác hoa thường vẫn còn.
#[tokio::test]
async fn view_va_trigger_nhac_bang_van_con() {
    let create: Steps = |plan| {
        with_code(plan);
        plan.sql_for(SQLITE, "CREATE VIEW reb_view AS SELECT name FROM reb_t")
            .sql_for(
                SQLITE,
                "CREATE TRIGGER reb_far AFTER INSERT ON reb_other \
                 BEGIN UPDATE reb_t SET name = 'far'; END",
            )
            .sql_for(
                SQLITE,
                "CREATE TRIGGER reb_case AFTER UPDATE ON Reb_T \
                 BEGIN INSERT INTO reb_log VALUES (new.id); END",
            );
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        apply(&database, create, without_code).await.unwrap();
        if database.backend() == SQLITE {
            write(&database, "INSERT INTO reb_other VALUES (1)").await.unwrap();
            assert_eq!(texts(&database, "SELECT name FROM reb_view").await, ["far"]);
            assert_eq!(texts(&database, "SELECT CAST(v AS TEXT) FROM reb_log").await, ["1"]);
        }
    })
    .await
    .unwrap();
}

/// Cột tự tăng đánh số tiếp, không cấp lại số đã dùng; cột tính được tính lại ở dạng mới.
#[tokio::test]
async fn cot_tu_tang_danh_so_tiep_va_cot_tinh_van_dung() {
    fn table(plan: &Plan, always: bool, name: schema::Column, n: schema::Column) -> Table {
        let number = match (plan.backend(), always) {
            (DatabaseBackend::Sqlite, _) => "PRIMARY KEY AUTOINCREMENT",
            (_, true) => "GENERATED ALWAYS AS IDENTITY PRIMARY KEY",
            (_, false) => "GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
        };
        Table::new("reb_t")
            .column(schema::integer("id").extra(number))
            .column(name)
            .column(n)
            .column(schema::integer_null("twice").extra("GENERATED ALWAYS AS (n * 2) STORED"))
    }
    fn create(plan: &mut Plan, always: bool) {
        let table = table(plan, always, schema::text("name"), schema::integer("n"));
        plan.create_table(table)
            .sql("INSERT INTO reb_t (name, n) VALUES ('a', 1), ('b', 2), ('c', 3)")
            .sql("DELETE FROM reb_t WHERE name = 'c'");
    }
    fn loosen(plan: &mut Plan, always: bool) {
        let table = table(plan, always, schema::text_null("name"), schema::integer_null("n"));
        plan.rebuild_table(Rebuild::to(table));
    }
    let kinds: [(Steps, Steps); 2] = [
        (|plan| create(plan, false), |plan| loosen(plan, false)),
        (|plan| create(plan, true), |plan| loosen(plan, true)),
    ];
    for (create, loosen) in kinds {
        TestDatabase::run(async |test| {
            let database = connect(test).await;
            apply(&database, create, loosen).await.unwrap();
            write(&database, "INSERT INTO reb_t (name, n) VALUES ('d', 4)").await.unwrap();
            let sql =
                "SELECT CAST(id AS TEXT) || name || CAST(twice AS TEXT) FROM reb_t ORDER BY id";
            assert_eq!(texts(&database, sql).await, ["1a2", "2b4", "4d8"]);
        })
        .await
        .unwrap();
    }
}

/// Cột số thường thành cột tự tăng: đánh số tiếp sau giá trị lớn nhất.
#[tokio::test]
async fn cot_so_thanh_cot_tu_tang() {
    let create: Steps = |plan| {
        plan.create_table(shape(schema::text("name"), Vec::new()))
            .sql("INSERT INTO reb_t (id, name) VALUES (1, 'a'), (5, 'b')");
    };
    let number: Steps = |plan| {
        let extra = match plan.backend() {
            DatabaseBackend::Sqlite => "PRIMARY KEY AUTOINCREMENT",
            DatabaseBackend::Postgres => "GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
        };
        let table = Table::new("reb_t").column(schema::integer("id").extra(extra));
        plan.rebuild_table(Rebuild::to(table.column(schema::text("name"))));
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        apply(&database, create, number).await.unwrap();
        write(&database, "INSERT INTO reb_t (name) VALUES ('c')").await.unwrap();
        let ids = texts(&database, "SELECT CAST(id AS TEXT) FROM reb_t ORDER BY id").await;
        assert_eq!(ids, ["1", "5", "6"]);
    })
    .await
    .unwrap();
}

/// Khoá ghép, và trên SQLite là bảng `WITHOUT ROWID` (không có `rowid` để chép).
#[tokio::test]
async fn khoa_ghep_va_bang_khong_rowid() {
    let create: Steps = |plan| {
        let columns =
            "(a integer NOT NULL, b integer NOT NULL, name text NOT NULL, PRIMARY KEY (a, b))";
        plan.sql_for(SQLITE, format!("CREATE TABLE reb_t {columns} WITHOUT ROWID"))
            .sql_for(POSTGRES, format!("CREATE TABLE reb_t {columns}"))
            .create_table(
                Table::new("reb_kid")
                    .column(schema::integer("id").primary_key())
                    .column(schema::integer_null("a"))
                    .column(schema::integer_null("b"))
                    .foreign_key(
                        ForeignKey::new("reb_kid_fk")
                            .from("reb_kid", ["a", "b"])
                            .to("reb_t", ["a", "b"])
                            .on_delete(ForeignKeyAction::Cascade),
                    ),
            )
            .sql("INSERT INTO reb_t VALUES (1, 1, 'x'), (1, 2, 'y')")
            .sql("INSERT INTO reb_kid VALUES (1, 1, 1), (2, 1, 2)");
    };
    let loosen: Steps = |plan| {
        let table = Table::new("reb_t")
            .column(schema::integer("a"))
            .column(schema::integer("b"))
            .column(schema::text_null("name"))
            .primary_key(["a", "b"]);
        plan.rebuild_table(Rebuild::to(table));
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        apply(&database, create, loosen).await.unwrap();
        let kids = "SELECT CAST(id AS TEXT) || name FROM reb_kid \
                    JOIN reb_t ON reb_t.a = reb_kid.a AND reb_t.b = reb_kid.b ORDER BY id";
        assert_eq!(texts(&database, kids).await, ["1x", "2y"]);
        assert!(write(&database, "INSERT INTO reb_kid VALUES (3, 9, 9)").await.is_err());
        write(&database, "DELETE FROM reb_t WHERE b = 1").await.unwrap();
        assert_eq!(texts(&database, kids).await, ["2y"]);
    })
    .await
    .unwrap();
}

/// Postgres: trigger được tạo lại và giữ trạng thái (đang tắt vẫn tắt); bảng có row level security thì từ chối.
#[tokio::test]
async fn postgres_giu_trang_thai_trigger_va_tu_choi_row_level_security() {
    let create: Steps = |plan| {
        with_code(plan);
        plan.sql_for(
            POSTGRES,
            "CREATE FUNCTION reb_f() RETURNS trigger LANGUAGE plpgsql AS \
             'BEGIN NEW.name := TG_NAME; RETURN NEW; END'",
        );
        for name in ["reb_on", "reb_zz_off"] {
            let on = "BEFORE INSERT ON reb_t FOR EACH ROW EXECUTE FUNCTION reb_f()";
            plan.sql_for(POSTGRES, format!("CREATE TRIGGER {name} {on}"));
        }
        plan.sql_for(POSTGRES, "ALTER TABLE reb_t DISABLE TRIGGER reb_zz_off");
    };
    let secured: Steps = |plan| {
        with_code(plan);
        plan.sql_for(POSTGRES, "ALTER TABLE reb_t ENABLE ROW LEVEL SECURITY")
            .sql_for(POSTGRES, "CREATE POLICY reb_policy ON reb_t USING (id > 1)");
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        apply(&database, create, without_code).await.unwrap();
        write(&database, "INSERT INTO reb_t (id, name) VALUES (2, 'z')").await.unwrap();
        let expected = if database.backend() == POSTGRES { "reb_on" } else { "z" };
        assert_eq!(texts(&database, "SELECT name FROM reb_t WHERE id = 2").await, [expected]);
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let outcome = apply(&database, secured, without_code).await;
        if database.backend() == POSTGRES {
            let error = outcome.unwrap_err();
            assert!(error.contains("would lose its row level security"), "{error}");
        } else {
            outcome.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Postgres: bảng có phân mảnh hay view đọc nó, và cột mà foreign key của bảng con trỏ tới, đều bị từ chối bằng lỗi nêu
/// tên thứ đó. SQLite giữ view, và cũng từ chối cột còn foreign key trỏ tới.
#[tokio::test]
async fn phan_manh_view_va_foreign_key_dung_cot_bi_bo() {
    let partitioned: Steps = |plan| {
        let columns = "(id integer PRIMARY KEY, name text NOT NULL, old_code integer)";
        plan.sql_for(POSTGRES, format!("CREATE TABLE reb_t {columns} PARTITION BY RANGE (id)"))
            .sql_for(SQLITE, format!("CREATE TABLE reb_t {columns}"));
    };
    let viewed: Steps = |plan| {
        with_code(plan);
        plan.sql("CREATE VIEW reb_view AS SELECT name FROM reb_t");
    };
    let referenced: Steps = |plan| {
        with_code(plan);
        plan.create_index(Index::unique("reb_t_code").on("reb_t", ["old_code"])).create_table(
            Table::new("reb_kid").column(schema::integer_null("code")).foreign_key(
                ForeignKey::new("reb_kid_fk")
                    .from("reb_kid", ["code"])
                    .to("reb_t", ["old_code"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
        );
    };
    for (create, on_postgres, on_sqlite) in [
        (partitioned, "lose its partitioning or inheritance", None),
        (viewed, "lose its view reb_view", None),
        (referenced, "foreign key reb_kid_fk of reb_kid", Some("table reb_kid")),
    ] {
        TestDatabase::run(async |test| {
            let database = connect(test).await;
            let outcome = apply(&database, create, without_code).await;
            let expected =
                if database.backend() == POSTGRES { Some(on_postgres) } else { on_sqlite };
            match expected {
                Some(expected) => {
                    let error = outcome.unwrap_err();
                    assert!(error.contains(expected), "{error}");
                }
                None => outcome.unwrap(),
            }
        })
        .await
        .unwrap();
    }
}

/// Migration ngay sau một lần dựng lại thấy dạng mới của bảng, kể cả câu không nêu tên cột.
#[tokio::test]
async fn migration_ke_tiep_thay_dang_moi() {
    let insert: Steps = |plan| {
        plan.sql("INSERT INTO reb_t VALUES (2, 'b')");
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let steps = vec![
            Step("m0001_first", with_code, nothing),
            Step("m0002_rebuild", without_code, nothing),
            Step("m0003_insert", insert, nothing),
        ];
        migrator(steps).up(&database).await.unwrap();
        assert_eq!(texts(&database, "SELECT name FROM reb_t ORDER BY id").await, ["a", "b"]);
    })
    .await
    .unwrap();
}

/// App đang ghi một dòng lúc migration bắt đầu: dòng đó được commit trong lúc migration chờ khoá, và phải còn sau khi
/// dựng lại — cả khi máy chủ Postgres đặt mức cô lập mặc định cao hơn.
#[tokio::test]
async fn dong_app_commit_trong_luc_cho_khoa_khong_bi_mat() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        apply(&database, with_code, nothing).await.unwrap();
        if database.backend() == POSTGRES {
            let name = texts(&database, "SELECT current_database()::text").await.remove(0);
            let level = "default_transaction_isolation = 'repeatable read'";
            write(&database, &format!("ALTER DATABASE \"{name}\" SET {level}")).await.unwrap();
        }
        let (app, migrating) = (connect(test).await, connect(test).await);
        let open = app.begin_write().await.unwrap();
        open.execute_unprepared("INSERT INTO reb_t (id, name) VALUES (50, 'late')").await.unwrap();
        let run = tokio::spawn(async move {
            let steps = vec![
                Step("m0001_first", with_code, nothing),
                Step("m0002_second", nothing, nothing),
                Step("m0003_rebuild", without_code, nothing),
            ];
            migrator(steps).up(&migrating).await.map(drop).map_err(|error| error.to_string())
        });
        if database.backend() == POSTGRES {
            // Chờ tới khi migration thật sự đứng chờ khoá bảng.
            let waiting =
                "SELECT pid::text FROM pg_locks WHERE NOT granted AND relation = 'reb_t'::regclass";
            while texts(&database, waiting).await.is_empty() {
                assert!(!run.is_finished(), "migration phải chờ app");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        open.commit().await.unwrap();
        run.await.unwrap().unwrap();
        assert_eq!(texts(&database, "SELECT name FROM reb_t ORDER BY id").await, ["a", "late"]);
    })
    .await
    .unwrap();
}

/// Hai tiến trình cùng chạy migration (mỗi bên một `Database`, qua khoá migration như lúc khởi động): đúng một bên chạy
/// từng bước.
#[tokio::test]
async fn hai_ben_cung_migration_thi_mot_ben_dung_lai() {
    async fn start(url: String) -> usize {
        let source = ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let config = reader.finish(config).unwrap().0;
        let lock = MigrationLock::acquire(&config, Duration::from_secs(60)).await.unwrap();
        let database = Database::connect(&config).await.unwrap();
        let steps = vec![
            Step("m0001_first", with_code, nothing),
            Step("m0002_second", without_code, nothing),
        ];
        let applied = migrator(steps).up(&database).await.unwrap().len();
        database.close().await.unwrap();
        lock.release().await.unwrap();
        applied
    }
    TestDatabase::run(async |test| {
        let sides: Vec<_> = (0..3).map(|_| tokio::spawn(start(test.url().to_owned()))).collect();
        let mut applied = Vec::new();
        for side in sides {
            applied.push(side.await.unwrap());
        }
        applied.sort_unstable();
        assert_eq!(applied, [0, 0, 2]);
        let database = connect(test).await;
        assert_eq!(texts(&database, "SELECT name FROM reb_t").await, ["a"]);
    })
    .await
    .unwrap();
}

/// Báo đã tới giữa chừng rồi đứng mãi.
struct Hangs(Arc<Notify>);

#[autoxide_kernel::async_trait]
impl DataStep for Hangs {
    async fn run(&self, _db: &MigrationDb<'_>) -> Result<(), Error> {
        self.0.notify_one();
        std::future::pending().await
    }
}

struct Hanging(Arc<Notify>);

impl Migration for Hanging {
    fn name(&self) -> &'static str {
        "m0002_hanging"
    }

    fn up(&self, plan: &mut Plan) {
        without_code(plan);
        plan.data(Hangs(self.0.clone()));
    }

    fn down(&self, _plan: &mut Plan) {}
}

/// Lượt chạy bị huỷ giữa chừng (future bị bỏ), sau khi bảng đã dựng lại: không đổi gì, chạy lại được.
#[tokio::test]
async fn bi_huy_giua_chung_thi_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let reached = Arc::new(Notify::new());
        let steps: Vec<Box<dyn Migration>> = vec![
            Box::new(Step("m0001_first", with_code, nothing)),
            Box::new(Hanging(reached.clone())),
        ];
        let hanging = Migrator::new(vec![ModuleMigrations::new("reb", steps)]).unwrap();
        let own = database.clone();
        let run = tokio::spawn(async move { hanging.up(&own).await.map(drop) });
        reached.notified().await;
        run.abort();
        assert!(run.await.unwrap_err().is_cancelled());
        let codes = "SELECT CAST(old_code AS TEXT) FROM reb_t";
        // Postgres huỷ transaction khi kết nối đóng: câu đọc chờ khoá bảng tới lúc đó.
        assert_eq!(texts(&database, codes).await, ["7"]);
        apply(&database, with_code, without_code).await.unwrap();
        assert_eq!(texts(&database, "SELECT name FROM reb_t").await, ["a"]);
    })
    .await
    .unwrap();
}

/// Chạy thử lùi bản: foreign key chỉ tắt cho `down` dựng lại bảng; `down` khác vẫn xoá kéo theo như lượt thật, nên dòng
/// con mất theo phải được báo.
#[tokio::test]
async fn chay_thu_lui_ban_bao_ca_dong_con_bi_xoa_theo() {
    let create: Steps = |plan| {
        with_code(plan);
        plan.create_table(
            Table::new("reb_kid")
                .column(schema::integer("id").primary_key())
                .column(schema::integer_null("t_id"))
                .foreign_key(
                    ForeignKey::new("reb_kid_fk")
                        .from("reb_kid", ["t_id"])
                        .to("reb_t", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        )
        .sql("INSERT INTO reb_t (id, name) VALUES (2, 'b')")
        .sql("INSERT INTO reb_kid (id, t_id) VALUES (1, 1), (2, 2)");
    };
    let widen: Steps = |plan| {
        let columns = vec![schema::integer_null("old_code"), schema::text_null("extra")];
        plan.rebuild_table(Rebuild::to(shape(schema::text("name"), columns)))
            .sql("UPDATE reb_t SET extra = 'x' WHERE id = 1");
    };
    let narrow: Steps = |plan| {
        let table = shape(schema::text("name"), vec![schema::integer_null("old_code")]);
        plan.rebuild_table(Rebuild::to(table).drop_column("extra"));
    };
    let deletes: Steps = |plan| {
        plan.sql("DELETE FROM reb_t WHERE id = 2");
    };
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let migrator = migrator(vec![
            Step("m0001_first", create, nothing),
            Step("m0002_widen", widen, narrow),
            Step("m0003_note", nothing, deletes),
        ]);
        migrator.up(&database).await.unwrap();
        let keep = |_: &str, name: &str| name == "m0001_first";
        for limits in [DryRunLimits::default(), DryRunLimits::default().with_servers_stopped()] {
            let plan = rollback_plan(&migrator, &database, &keep, limits).await.unwrap();
            let mut lost: Vec<_> = plan
                .data_loss
                .iter()
                .map(|lost| (lost.table.as_str(), lost.column.as_deref(), lost.rows))
                .collect();
            lost.sort_unstable();
            assert_eq!(
                lost,
                [("reb_kid", None, 1), ("reb_t", None, 1), ("reb_t", Some("extra"), 1)]
            );
            assert_eq!(texts(&database, "SELECT CAST(id AS TEXT) FROM reb_kid").await.len(), 2);
        }
        rollback(&migrator, &database, &keep).await.unwrap();
        assert_eq!(texts(&database, "SELECT CAST(id AS TEXT) FROM reb_kid").await, ["1"]);
    })
    .await
    .unwrap();
}
