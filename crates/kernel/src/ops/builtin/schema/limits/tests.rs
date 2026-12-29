//! Nâng cấp từ bản còn gói (0.9.x): từ chối khi gói đang áp cho khách giữ lại module hay tính năng (không đổi gì), đổi mức
//! của gói sang hạn mức mà khách nào chịu mức nào vẫn đúng như cũ, và lùi lại không gỡ hạn mức nào. Cả SQLite và Postgres.

use super::*;
use crate::database::Database;
use crate::migration::{Migrator, ModuleMigrations};
use autoxide_testkit::TestDatabase;

const NAME: &str = "m0014_tenant_limits";

fn migrator() -> Migrator {
    Migrator::new(vec![ModuleMigrations::new("kernel", crate::ops::builtin::migrations())]).unwrap()
}

async fn connect(test: &TestDatabase) -> Database {
    let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = crate::config::ConfigReader::new(&source);
    let config = crate::config::Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    Database::connect(&config.database).await.unwrap()
}

/// Database của bản 0.9.1, chưa có `m0014`.
async fn before(test: &TestDatabase) -> (Database, Migrator) {
    let (database, migrator) = (connect(test).await, migrator());
    migrator.up_where(&database, &|_: &str, name: &str| name != NAME).await.unwrap();
    (database, migrator)
}

/// Một câu ghi: chữ SQL và giá trị theo tên (`:at` luôn có sẵn).
#[derive(Default)]
struct Write {
    sql: String,
    ids: Vec<(&'static str, Option<Uuid>)>,
    texts: Vec<(&'static str, String)>,
    flag: Option<bool>,
}

impl From<&str> for Write {
    fn from(sql: &str) -> Self {
        Write { sql: sql.to_owned(), ..Write::default() }
    }
}

async fn sql(database: &Database, statements: impl IntoIterator<Item = Write>) {
    let transaction = database.begin_write().await.unwrap();
    let db = MigrationDb::of(&transaction);
    for statement in statements {
        let mut query = db.sql(&statement.sql);
        if statement.sql.contains(":at") {
            query = query.bind("at", Timestamp::from_utc(2026, 1, 1, 0, 0, 0).unwrap());
        }
        for (name, value) in statement.ids {
            query = query.bind(name, value);
        }
        for (name, value) in statement.texts {
            query = query.bind(name, value);
        }
        if let Some(flag) = statement.flag {
            query = query.bind("flag", flag);
        }
        query.execute().await.unwrap();
    }
    transaction.commit().await.unwrap();
}

async fn rows<T: crate::unstable::db::FromRow>(database: &Database, query: &str) -> Vec<T> {
    let transaction = database.begin_write().await.unwrap();
    let found = MigrationDb::of(&transaction).sql(query).all::<T>().await.unwrap();
    transaction.rollback().await.unwrap();
    found
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// Khách `n`, trạng thái `status`; `copies`: khách gốc của sandbox.
fn tenant(n: u128, status: &str, copies: Option<u128>) -> Write {
    Write {
        sql: "INSERT INTO kernel_tenants \
              (id, slug, name, status, placement_id, sandbox_of, created_at, updated_at) \
              VALUES (:id, :slug, 'T', :status, :placement, :copies, :at, :at)"
            .to_owned(),
        ids: vec![("id", Some(id(n))), ("placement", Some(id(900))), ("copies", copies.map(id))],
        texts: vec![("slug", format!("t{n}")), ("status", status.to_owned())],
        flag: None,
    }
}

/// Gói `n`: `lists` là danh sách module và tính năng.
fn old_plan(n: u128, is_default: bool, lists: [&str; 2], limits: &str) -> Write {
    Write {
        sql: "INSERT INTO kernel_plans \
              (id, code, name, is_default, modules, features, limits, created_at, updated_at) \
              VALUES (:id, :code, 'Plan', :flag, :modules, :features, :limits, :at, :at)"
            .to_owned(),
        ids: vec![("id", Some(id(n)))],
        texts: vec![
            ("code", format!("plan{n}")),
            ("modules", lists[0].to_owned()),
            ("features", lists[1].to_owned()),
            ("limits", limits.to_owned()),
        ],
        flag: Some(is_default),
    }
}

fn assign(tenant: u128, plan: u128, limits: &str) -> Write {
    Write {
        // tenant-scope: test ghi thẳng gói của từng khách.
        sql: "INSERT INTO kernel_tenant_plans \
              (id, tenant_id, plan_id, limits, created_at, updated_at) \
              VALUES (:id, :owner, :plan, :limits, :at, :at)"
            .to_owned(),
        ids: vec![
            ("id", Some(id(tenant + 1000))),
            ("owner", Some(id(tenant))),
            ("plan", Some(id(plan))),
        ],
        texts: vec![("limits", limits.to_owned())],
        flag: None,
    }
}

const ALL: [&str; 2] = ["[\"*\"]", "[\"*\"]"];

/// Mức sau nâng cấp: (khách, JSON mức), theo id.
async fn levels(database: &Database) -> Vec<(Uuid, serde_json::Value)> {
    let found: Vec<(Uuid, String)> =
        rows(database, "SELECT tenant_id, limits FROM kernel_tenant_limits ORDER BY tenant_id")
            .await;
    found.into_iter().map(|(id, text)| (id, serde_json::from_str(&text).unwrap())).collect()
}

#[tokio::test]
async fn doi_muc_cua_goi_sang_han_muc() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        sql(
            &database,
            [
                tenant(1, "active", None),
                tenant(2, "active", None),
                tenant(3, "suspended", None),
                tenant(4, "active", None),
                tenant(5, "deleted", None),
                tenant(6, "merged", None),
                tenant(7, "active", Some(6)),
                old_plan(50, true, ALL, r#"{"a.x": 5, "a.y": 7}"#),
                old_plan(51, false, ALL, r#"{"a.x": 3, "a.z": 0}"#),
                // Không khách nào phục vụ được ở gói này: nó giữ lại module cũng không cản nâng cấp.
                old_plan(52, false, ["[]", "[]"], r#"{"a.x": 1}"#),
                assign(1, 51, r#"{"a.z": 9}"#),
                assign(2, 50, r#"{"a.y": null}"#),
                assign(3, 50, "{}"),
                assign(5, 52, "{}"),
                assign(6, 51, "{}"),
            ],
        )
        .await;
        migrator.up(&database).await.unwrap();
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let mut expected = vec![
            (DEFAULT_TENANT.as_uuid(), json(r#"{"a.x": 5, "a.y": 7}"#)),
            // Gói 51 thay hẳn gói mặc định: `a.y` không giới hạn, `a.z` theo mức riêng.
            (id(1), json(r#"{"a.x": 3, "a.y": null, "a.z": 9}"#)),
            (id(2), json(r#"{"a.y": null}"#)),
            // Đã gộp, nhưng sandbox còn sống của nó (7) theo mức của nó.
            (id(6), json(r#"{"a.x": 3, "a.y": null, "a.z": 0}"#)),
        ];
        expected.sort_by_key(|(id, _)| *id);
        assert_eq!(levels(&database).await, expected);

        // Lùi lại: một gói đủ mọi module mang mức mặc định, khách có mức riêng ở gói đó với mức riêng.
        migrator.down(&database, "kernel", 1).await.unwrap();
        let plans: Vec<(bool, String, String, String)> =
            rows(&database, "SELECT is_default, modules, features, limits FROM kernel_plans").await;
        let [(is_default, modules, features, limits)] = plans.as_slice() else {
            panic!("{plans:?}");
        };
        assert!(*is_default);
        assert_eq!([modules.as_str(), features.as_str()], ALL);
        assert_eq!(
            json(limits),
            expected.iter().find(|(id, _)| *id == DEFAULT_TENANT.as_uuid()).unwrap().1
        );
        let assigned: Vec<(Uuid, String)> =
            rows(&database, "SELECT tenant_id, limits FROM kernel_tenant_plans ORDER BY tenant_id")
                .await;
        let assigned: Vec<(Uuid, serde_json::Value)> =
            assigned.into_iter().map(|(id, text)| (id, json(&text))).collect();
        let own: Vec<_> =
            expected.iter().filter(|(id, _)| *id != DEFAULT_TENANT.as_uuid()).cloned().collect();
        assert_eq!(assigned, own);
        // Lên lại từ bản vừa lùi: đúng mức cũ (gói 6 đã gộp vẫn giữ cho sandbox).
        migrator.up(&database).await.unwrap();
        assert_eq!(levels(&database).await, expected);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_goi_thi_khong_co_muc() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        sql(&database, [tenant(1, "active", None)]).await;
        migrator.up(&database).await.unwrap();
        assert_eq!(levels(&database).await, []);
        migrator.down(&database, "kernel", 1).await.unwrap();
        let plans: Vec<(i64,)> = rows(&database, "SELECT COUNT(*) FROM kernel_plans").await;
        assert_eq!(plans, [(0,)]);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Gói đang áp cho một khách mà thiếu module hay tính năng: từ chối, không đổi gì, nêu đúng gói; đặt `["*"]` thì chạy.
#[tokio::test]
async fn tu_choi_khi_goi_giu_lai_module_hay_tinh_nang() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        sql(
            &database,
            [
                tenant(1, "active", None),
                tenant(2, "active", Some(1)),
                tenant(3, "active", None),
                old_plan(50, true, ["[\"*\"]", "[\"auth.scim\"]"], "{}"),
                old_plan(51, false, ["[\"notes\"]", "[\"*\"]"], r#"{"a.x": 3}"#),
                assign(1, 51, "{}"),
            ],
        )
        .await;
        let refuse = async |codes: &[&str], not: &[&str]| {
            let error = migrator.up(&database).await.unwrap_err();
            let text = format!("{error:?}");
            for code in codes {
                assert!(text.contains(code), "{text}");
            }
            for code in not {
                assert!(!text.contains(code), "{text}");
            }
            // Còn nguyên: bản cũ chạy tiếp được.
            let plans: Vec<(i64,)> = rows(&database, "SELECT COUNT(*) FROM kernel_plans").await;
            assert_eq!(plans, [(2,)]);
        };
        refuse(&["plan50", "plan51"], &[]).await;
        // Khách 3 (không gán gói) đi: gói mặc định không còn áp cho ai.
        sql(&database, ["UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 't3'".into()])
            .await;
        refuse(&["plan51"], &["plan50"]).await;
        // Khách 1 đã gộp, nhưng sandbox của nó vẫn theo gói của nó.
        sql(&database, ["UPDATE kernel_tenants SET status = 'merged' WHERE slug = 't1'".into()])
            .await;
        refuse(&["plan51"], &["plan50"]).await;
        sql(
            &database,
            ["UPDATE kernel_plans SET modules = '[\"*\"]' WHERE code = 'plan51'".into()],
        )
        .await;
        migrator.up(&database).await.unwrap();
        assert_eq!(levels(&database).await, [(id(1), serde_json::json!({"a.x": 3}))]);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Lượt của job bảo trì tên cũ còn trong hàng đợi được dọn, job khác còn nguyên.
#[tokio::test]
async fn don_job_bao_tri_ten_cu() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        let job = |n: u128, kind: &str| Write {
            // tenant-scope: test ghi thẳng một job của khách nền tảng.
            sql: "INSERT INTO kernel_jobs \
                  (id, tenant_id, kind, payload, run_at, attempts, max_attempts, created_at) \
                  VALUES (:id, :owner, :kind, :payload, :at, 0, 3, :at)"
                .to_owned(),
            ids: vec![("id", Some(id(n))), ("owner", Some(DEFAULT_TENANT.as_uuid()))],
            texts: vec![("kind", kind.to_owned()), ("payload", "{}".to_owned())],
            flag: None,
        };
        sql(&database, [job(1, "kernel.plan_upkeep"), job(2, "kernel.other")]).await;
        migrator.up(&database).await.unwrap();
        let left: Vec<(String,)> = rows(&database, "SELECT kind FROM kernel_jobs").await;
        assert_eq!(left, [("kernel.other".to_owned(),)]);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}
