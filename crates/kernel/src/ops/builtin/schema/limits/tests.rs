// Nâng cấp từ bản còn gói (0.9.x): từ chối khi gói đang áp cho khách giữ lại module hay tính năng (không đổi gì), đổi mức
// của gói sang hạn mức mà khách nào chịu mức nào vẫn đúng như cũ (chỗ không biết mức cũ thì cũng từ chối), và lùi lại không gỡ hạn mức nào. Cả SQLite và Postgres.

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

// Database của bản 0.9.1, chưa có `m0014`.
async fn before(test: &TestDatabase) -> (Database, Migrator) {
    let (database, migrator) = (connect(test).await, migrator());
    migrator.up_where(&database, &|_: &str, name: &str| name != NAME).await.unwrap();
    (database, migrator)
}

// Một câu ghi: chữ SQL và giá trị theo tên (`:at` luôn có sẵn).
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

// Khách `n`, trạng thái `status`; `copies`: khách gốc của sandbox.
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

// Gói `n`: `lists` là danh sách module và tính năng.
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

// Một job đang chờ, của khách nền tảng.
fn job(n: u128, kind: &str) -> Write {
    Write {
        // tenant-scope: test ghi thẳng một job của khách nền tảng.
        sql: "INSERT INTO kernel_jobs \
              (id, tenant_id, kind, payload, run_at, attempts, max_attempts, created_at) \
              VALUES (:id, :owner, :kind, :payload, :at, 0, 3, :at)"
            .to_owned(),
        ids: vec![("id", Some(id(n))), ("owner", Some(DEFAULT_TENANT.as_uuid()))],
        texts: vec![("kind", kind.to_owned()), ("payload", "{}".to_owned())],
        flag: None,
    }
}

const ALL: [&str; 2] = ["[\"*\"]", "[\"*\"]"];

// Mức sau nâng cấp: (khách, JSON mức), theo id.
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
                old_plan(50, true, ALL, r#"{"auth.members": 5, "organizations.units.team": 7}"#),
                old_plan(51, false, ALL, r#"{"auth.members": 3, "notes.notes": 0}"#),
                // Không khách nào phục vụ được ở gói này: nó giữ lại module cũng không cản nâng cấp.
                old_plan(52, false, ["[]", "[]"], r#"{"auth.members": 1}"#),
                assign(1, 51, r#"{"notes.notes": 9}"#),
                assign(2, 50, r#"{"organizations.units.team": null}"#),
                assign(3, 50, "{}"),
                assign(5, 52, "{}"),
                assign(6, 51, "{}"),
            ],
        )
        .await;
        migrator.up(&database).await.unwrap();
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let mut expected = vec![
            (
                DEFAULT_TENANT.as_uuid(),
                json(r#"{"auth.members": 5, "organizations.units.team": 7}"#),
            ),
            // Gói 51 thay hẳn gói mặc định: `organizations.units.team` không giới hạn, `notes.notes` theo mức riêng.
            (
                id(1),
                json(r#"{"auth.members": 3, "organizations.units.team": null, "notes.notes": 9}"#),
            ),
            (id(2), json(r#"{"organizations.units.team": null}"#)),
            // Đã gộp, nhưng sandbox còn sống của nó (7) theo mức của nó.
            (
                id(6),
                json(r#"{"auth.members": 3, "organizations.units.team": null, "notes.notes": 0}"#),
            ),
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
        sql(&database, [job(1, "kernel.usage_upkeep"), job(2, "kernel.other")]).await;
        migrator.down(&database, "kernel", 1).await.unwrap();
        let plans: Vec<(i64,)> = rows(&database, "SELECT COUNT(*) FROM kernel_plans").await;
        assert_eq!(plans, [(0,)]);
        // Lùi cũng dọn job của bản mới, kể cả khi không có mức nào.
        let left: Vec<(String,)> = rows(&database, "SELECT kind FROM kernel_jobs").await;
        assert_eq!(left, [("kernel.other".to_owned(),)]);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Gói đang áp cho một khách mà thiếu module hay tính năng: từ chối, không đổi gì, nêu đúng gói; đặt `["*"]` thì chạy.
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
                old_plan(51, false, ["[\"notes\"]", "[\"*\"]"], r#"{"auth.members": 3}"#),
                assign(1, 51, "{}"),
            ],
        )
        .await;
        let refuse = async |codes: &[&str], not: &[&str]| {
            let error = migrator.up(&database).await.unwrap_err();
            let text = format!("{error}");
            assert!(text.contains("kernel.plans_withhold_modules"), "{text}");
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
        assert_eq!(levels(&database).await, [(id(1), serde_json::json!({"auth.members": 3}))]);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Lượt của job bảo trì tên cũ còn trong hàng đợi được dọn, job khác còn nguyên.
#[tokio::test]
async fn don_job_bao_tri_ten_cu() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        sql(&database, [job(1, "kernel.plan_upkeep"), job(2, "kernel.other")]).await;
        migrator.up(&database).await.unwrap();
        let left: Vec<(String,)> = rows(&database, "SELECT kind FROM kernel_jobs").await;
        assert_eq!(left, [("kernel.other".to_owned(),)]);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Mức thật sự áp cho khách sau nâng cấp, đọc bằng đúng dịch vụ hạn mức của bản mới.
async fn applied(database: &Database, tenant: u128) -> Levels {
    crate::db::register_control_plane(["kernel_tenant_limits", "kernel_tenants"]);
    let (catalog, _) = crate::entitlement::EntitlementCatalog::build(vec![]);
    let service = crate::entitlement::provider::LimitService::new(
        crate::tenancy::DatabaseRegistry::single(database.clone()),
        catalog,
        crate::event::Outbox::of_kernel(),
        std::time::Duration::ZERO,
        std::sync::Weak::new(),
    );
    let tenant = crate::tenancy::TenantId::from_uuid(id(tenant));
    service.snapshot(tenant).await.unwrap().limits.clone().into_iter().collect()
}

fn wanted(levels: &[(&str, Option<i64>)]) -> Levels {
    levels.iter().map(|(key, level)| ((*key).to_owned(), *level)).collect()
}

fn sandbox(n: u128) -> Write {
    format!("UPDATE kernel_tenants SET kind = 'sandbox' WHERE slug = 't{n}'").as_str().into()
}

// Hạn mức có mặc định của máy chủ: "không đặt" khác "không giới hạn". Mức nằm ở cấu hình
// hay của module ở repo riêng: migration không biết nên từ chối, nêu gói và khoá; đặt mức rõ ràng thì chạy.
#[tokio::test]
async fn khong_go_muc_mac_dinh_cua_may_chu() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        let default = r#"{"kernel.sandboxes": 3, "kernel.api_rate_per_minute": 600, "mail.rate_per_hour": 500,
                          "mail.rate_per_minute": 50, "shop.orders": 9, "auth.membership": 4, "files.storage_bytes": 7}"#;
        sql(
            &database,
            [
                tenant(1, "active", None),
                tenant(2, "active", None),
                old_plan(50, true, ALL, default),
                old_plan(51, false, ALL, r#"{"auth.members": 5}"#),
                // Gói không khách nào dùng: không cản.
                old_plan(52, false, ALL, "{}"),
                assign(1, 51, r#"{"mail.rate_per_minute": 20}"#),
                assign(2, 50, "{}"),
            ],
        )
        .await;
        let text = migrator.up(&database).await.unwrap_err().to_string();
        assert!(text.contains("kernel.plan_limits_unclear"), "{text}");
        for key in ["kernel.api_rate_per_minute", "mail.rate_per_hour", "shop.orders", "auth.membership"] {
            assert!(text.contains(&format!("plan51: {key}")), "{key}: {text}");
        }
        for key in ["kernel.sandboxes", "mail.rate_per_minute", "files.storage_bytes", "plan50", "plan52"] {
            assert!(!text.contains(key), "{key}: {text}");
        }
        let plans: Vec<(i64,)> = rows(&database, "SELECT COUNT(*) FROM kernel_plans").await;
        assert_eq!(plans, [(3,)]);

        let explicit = r#"{"auth.members": 5, "kernel.api_rate_per_minute": 300, "mail.rate_per_hour": null,
                           "shop.orders": 2, "auth.membership": 1}"#;
        sql(
            &database,
            [Write {
                sql: "UPDATE kernel_plans SET limits = :limits WHERE code = 'plan51'".to_owned(),
                texts: vec![("limits", explicit.to_owned())],
                ..Write::default()
            }],
        )
        .await;
        migrator.up(&database).await.unwrap();
        let expected = wanted(&[
            ("auth.members", Some(5)),
            ("auth.membership", Some(1)),
            ("files.storage_bytes", None),
            ("kernel.api_rate_per_minute", Some(300)),
            ("mail.rate_per_hour", None),
            ("mail.rate_per_minute", Some(20)),
            ("shop.orders", Some(2)),
        ]);
        assert_eq!(applied(&database, 1).await, expected);
        // Hạn mức `kernel.sandboxes` không còn: mức đã đặt bị bỏ.
        let mut default: Levels = serde_json::from_str(default).unwrap();
        default.remove("kernel.sandboxes");
        assert_eq!(applied(&database, 2).await, default);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Sandbox có gói riêng giữ đúng mức của gói đó, không rơi về mức của khách gốc, kể cả khi không còn mức riêng nào để ghi.
#[tokio::test]
async fn sandbox_co_goi_rieng_khong_theo_khach_goc() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        sql(
            &database,
            [
                tenant(1, "active", None),
                tenant(2, "active", Some(1)),
                tenant(3, "active", Some(1)),
                sandbox(2),
                sandbox(3),
                old_plan(50, true, ALL, r#"{"auth.members": 2}"#),
                old_plan(51, false, ALL, r#"{"auth.members": 100}"#),
                assign(1, 51, "{}"),
                assign(2, 50, "{}"),
            ],
        )
        .await;
        migrator.up(&database).await.unwrap();
        assert_eq!(applied(&database, 1).await, wanted(&[("auth.members", Some(100))]));
        assert_eq!(applied(&database, 2).await, wanted(&[("auth.members", Some(2))]));
        // Không có gói riêng: theo khách gốc.
        assert_eq!(applied(&database, 3).await, wanted(&[("auth.members", Some(100))]));
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sandbox_o_goi_khong_muc_khong_theo_khach_goc() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        sql(
            &database,
            [
                tenant(1, "active", None),
                tenant(2, "active", Some(1)),
                sandbox(2),
                old_plan(51, false, ALL, r#"{"auth.members": 3}"#),
                old_plan(52, false, ALL, "{}"),
                assign(1, 51, "{}"),
                assign(2, 52, "{}"),
            ],
        )
        .await;
        migrator.up(&database).await.unwrap();
        assert_eq!(applied(&database, 1).await, wanted(&[("auth.members", Some(3))]));
        assert_eq!(applied(&database, 2).await, wanted(&[]));
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Khách gốc đã gộp mà sandbox còn sống có gói riêng: gói của khách gốc không áp cho ai, thiếu mức cũng không cản.
#[tokio::test]
async fn goi_cua_khach_goc_da_gop_khong_can_khi_sandbox_co_goi_rieng() {
    TestDatabase::run(async |test| {
        let (database, migrator) = before(test).await;
        sql(
            &database,
            [
                tenant(1, "merged", None),
                tenant(2, "active", Some(1)),
                sandbox(2),
                old_plan(50, true, ALL, r#"{"mail.rate_per_hour": 5}"#),
                old_plan(51, false, ALL, "{}"),
                assign(1, 51, "{}"),
                assign(2, 50, "{}"),
            ],
        )
        .await;
        migrator.up(&database).await.unwrap();
        assert_eq!(applied(&database, 2).await, wanted(&[("mail.rate_per_hour", Some(5))]));
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}
