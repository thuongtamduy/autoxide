//! Tách / gộp khách (`tenancy::relocate`) với một module mẫu khai chính sách cho từng bảng:
//! tách nhánh `north` của khách `a` (database chính) thành khách riêng ở database `spare`, giữ khoá
//! chính và đổi `tenant_id`; gộp ngược lại thì mọi dòng của `a` y như trước khi tách. Kế hoạch
//! (dry-run) báo số dòng và xung đột; chạy lại được sau khi "chết" ở mỗi bước; REST chỉ cho nhân sự
//! nền tảng, khách chỉ gửi yêu cầu. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::ExprTrait as _;
use sea_orm::sea_query::{Alias, Expr, Query};
use serde_json::{Value, json};
use uuid::Uuid;

mod before_freeze;
mod cancel;
mod dead_database;
mod depth;
mod docs;
mod erased_meanwhile;
mod gave_up;
mod late_work;
mod leftovers;
mod lifecycle;
mod links;
mod move_taken;
mod narrow;
mod overtaken;
mod owed_events;
mod planned;
mod provision_target;
mod purging;
mod remap;
mod row_exports;
mod sealed;
mod shop;
mod split_rows;
mod stalled;
mod start_together;
mod taken_over;
mod tenant_tree;
mod tools;
mod trash;
mod travel;
mod undeclared;
mod worker;
use shop::{Gate, Shop};

const PLATFORM: [&str; 2] = ["kernel.tenants.relocate", "kernel.tenants.read"];

async fn app(test: &TestDatabase) -> TestApp {
    app_with(test, Shop::default()).await
}

async fn app_with(test: &TestDatabase, shop: Shop) -> TestApp {
    app_built(TestApp::builder(test), shop).await
}

async fn app_built(builder: autoxide_testkit::TestAppBuilder<'_>, shop: Shop) -> TestApp {
    app_draining(builder, shop, "5").await
}

/// Như [`app_built`], chờ hàng đợi cạn tối đa `seconds` giây.
async fn app_draining(
    builder: autoxide_testkit::TestAppBuilder<'_>,
    shop: Shop,
    seconds: &str,
) -> TestApp {
    let app = builder
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", seconds)
        .module(shop)
        .tenant("a")
        .tenant("b")
        .placement("spare")
        .user("platform", 1, &PLATFORM)
        .user(
            "operator",
            4,
            &["kernel.tenants.read", "kernel.tenants.manage", "kernel.tenants.delete"],
        )
        .user_in("a", "token-a", 2, &["kernel.relocations.request"])
        .user_in("b", "token-b", 3, &["kernel.relocations.request"])
        .build()
        .await
        .unwrap();
    // Bước đóng băng không chờ TTL cache + thời gian tối đa của request (không hạ timeout HTTP).
    app.skip_relocation_wait().unwrap();
    app
}

async fn tenant(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
}

async fn insert(database: &Database, table: &str, columns: &[&str], values: Vec<sea_orm::Value>) {
    let insert = Query::insert()
        .into_table(Alias::new(table))
        .columns(columns.iter().map(|column| Alias::new(*column)))
        .values_panic(values.into_iter().map(Into::into))
        .to_owned();
    database.write().execute(&insert).await.unwrap();
}

/// Cây của `a`: gốc → north → north-shop; gốc → south. Món, dòng, ghi chú, cài đặt, người mua.
struct Seeded {
    north: OrgId,
    north_shop: OrgId,
    south: OrgId,
}

async fn seed(app: &TestApp) -> Seeded {
    // Event của lúc tạo khách: giao hết (tách / gộp chờ hàng đợi của khách rỗng).
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    let a = tenant(app, "a").await;
    let (north, north_shop, south) = (
        OrgId::from_uuid(Uuid::now_v7()),
        OrgId::from_uuid(Uuid::now_v7()),
        OrgId::from_uuid(Uuid::now_v7()),
    );
    let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, a.id()).await.unwrap();
    OrgTree::insert(&write, a.id(), north, root, 8).await.unwrap();
    OrgTree::insert(&write, a.id(), north_shop, north, 8).await.unwrap();
    OrgTree::insert(&write, a.id(), south, root, 8).await.unwrap();
    write.commit().await.unwrap();
    let db = a.database();
    let t = a.id().as_uuid();
    for (name, org) in [("kettle", north_shop), ("teapot", north), ("cup", south)] {
        let item = Uuid::now_v7();
        insert(
            db,
            "shop_items",
            &["id", "tenant_id", "org_id", "name"],
            vec![item.into(), t.into(), org.as_uuid().into(), name.into()],
        )
        .await;
        insert(
            db,
            "shop_lines",
            &["id", "tenant_id", "item_id", "quantity"],
            vec![Uuid::now_v7().into(), t.into(), item.into(), 2i64.into()],
        )
        .await;
    }
    insert(
        db,
        "shop_settings",
        &["tenant_id", "key", "value"],
        vec![t.into(), "currency".into(), "VND".into()],
    )
    .await;
    insert(
        db,
        "shop_contacts",
        &["id", "tenant_id", "email"],
        vec![Uuid::now_v7().into(), t.into(), "an@example.com".into()],
    )
    .await;
    Seeded { north, north_shop, south }
}

/// Mọi dòng của khách `tenant` trong các bảng của `shop` và cây tổ chức, dạng chữ, theo thứ tự.
/// Cột `u:` là UUID, `n:` số nguyên 4 byte, `i:` số nguyên 8 byte, còn lại chữ.
async fn dump(database: &Database, tenant: TenantId) -> Vec<String> {
    let tables: [(&str, &[&str]); 7] = [
        ("shop_items", &["u:id", "u:org_id", "name"]),
        ("shop_lines", &["u:id", "u:item_id", "i:quantity"]),
        ("shop_notes", &["u:id", "u:org_id", "u:item_id"]),
        ("shop_settings", &["key", "value"]),
        ("shop_contacts", &["u:id", "email"]),
        ("kernel_org_units", &["u:id", "u:parent_id", "n:depth"]),
        ("kernel_org_closure", &["u:ancestor_id", "u:descendant_id", "n:depth"]),
    ];
    let mut rows = Vec::new();
    for (table, columns) in tables {
        let names: Vec<&str> =
            columns.iter().map(|column| column.rsplit(':').next().unwrap()).collect();
        let select = Query::select()
            .columns(names.iter().map(|name| Alias::new(*name)))
            .from(Alias::new(table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
            .to_owned();
        for row in database.write().query_all(&select).await.unwrap() {
            let values: Vec<String> = columns
                .iter()
                .zip(&names)
                .map(|(column, name)| {
                    if column.starts_with("u:") {
                        row.try_get::<Option<Uuid>>("", name).unwrap().map(|id| id.to_string())
                    } else if column.starts_with("n:") {
                        row.try_get::<Option<i32>>("", name).unwrap().map(|n| n.to_string())
                    } else if column.starts_with("i:") {
                        row.try_get::<Option<i64>>("", name).unwrap().map(|n| n.to_string())
                    } else {
                        row.try_get::<Option<String>>("", name).unwrap()
                    }
                    .unwrap_or_default()
                })
                .collect();
            rows.push(format!("{table}:{}", values.join("|")));
        }
    }
    rows.sort();
    rows
}

async fn count(database: &Database, table: &str, tenant: TenantId) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", "n").unwrap()
}

fn split(north: OrgId) -> RelocationInput {
    RelocationInput::new(
        RelocationKind::Split,
        "a".to_owned(),
        "The north branch becomes its own company (contract 2026-11).".to_owned(),
    )
    .org_id(Some(north.as_uuid()))
    .slug(Some("a-north".to_owned()))
    .name(Some("A North".to_owned()))
    .placement(Some("spare".to_owned()))
}

fn merge(root: OrgId) -> RelocationInput {
    RelocationInput::new(
        RelocationKind::Merge,
        "a-north".to_owned(),
        "The north branch comes back.".to_owned(),
    )
    .into(Some("a".to_owned()))
    .under_org(Some(root.as_uuid()))
}

fn table<'a>(plan: &'a Value, name: &str) -> &'a Value {
    plan["tables"].as_array().unwrap().iter().find(|table| table["table"] == json!(name)).unwrap()
}

#[tokio::test]
async fn split_then_merge_roundtrip_restores_original_data() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let main = a.database().clone();
        let before = dump(&main, a.id()).await;

        // Dry-run: số dòng mỗi bảng, không đổi gì.
        let plan = service.plan(&split(seeded.north), Language::En).await.unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        assert_eq!(table(&plan, "shop_items")["rows"], json!(2));
        assert_eq!(table(&plan, "shop_items")["action"], json!("move"));
        assert_eq!(table(&plan, "shop_lines")["rows"], json!(2));
        assert_eq!(table(&plan, "shop_settings")["action"], json!("copy"));
        assert_eq!(table(&plan, "shop_contacts")["action"], json!("stay"));
        assert_eq!(table(&plan, "kernel_org_units")["rows"], json!(2));
        assert_eq!(dump(&main, a.id()).await, before);

        // Tách: khách mới có ID của nút `north`, ở database `spare`.
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        let north = tenant(&app, "a-north").await;
        assert_eq!(north.id().as_uuid(), seeded.north.as_uuid());
        assert_eq!(north.status().as_str(), "active");
        let spare = north.database().clone();
        assert_eq!(count(&spare, "shop_items", north.id()).await, 2);
        assert_eq!(count(&spare, "shop_lines", north.id()).await, 2);
        assert_eq!(count(&spare, "shop_settings", north.id()).await, 1);
        assert_eq!(count(&spare, "shop_contacts", north.id()).await, 0);
        assert_eq!(count(&main, "shop_items", a.id()).await, 1);
        assert_eq!(count(&main, "shop_settings", a.id()).await, 1);
        // Nút `north` là gốc của khách mới (độ sâu 0, không cha); `north-shop` ở độ sâu 1.
        let units = dump(&spare, north.id()).await;
        assert!(units.contains(&format!("kernel_org_units:{}||0", seeded.north)), "{units:?}");
        assert!(
            units.contains(&format!("kernel_org_units:{}|{}|1", seeded.north_shop, seeded.north)),
            "{units:?}"
        );
        assert_eq!(count(&spare, "kernel_org_closure", north.id()).await, 3);
        assert_eq!(count(&main, "kernel_org_closure", a.id()).await, 3);
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");

        // Event `kernel.relocation_finished` ở khách mới: giao trước (gộp chờ hàng đợi rỗng).
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        // Dòng không đi theo khi gộp (bảng `ephemeral`): khách gộp xong thì không còn ở đâu.
        let (now, id) = (autoxide_kernel::time::Timestamp::now(), north.id().as_uuid());
        let flag =
            vec![id.into(), Uuid::now_v7().into(), id.into(), "k".into(), "1".into(), now.into()];
        let columns = ["tenant_id", "id", "user_id", "key", "value", "updated_at"];
        insert(&spare, "kernel_user_flags", &columns, flag).await;
        // Job hẹn giờ của khách sắp gộp (chưa tới hạn: bước rút hàng đợi không chờ): gộp xong thành dead-letter.
        let mut options = autoxide_kernel::job::EnqueueOptions::default();
        options.run_at = Some(now + jiff::SignedDuration::from_hours(1));
        let write = autoxide_testkit::all_tenants(&spare).begin_write().await.unwrap();
        let later = autoxide_kernel::job::JobQueue::new("kernel");
        later.enqueue(&write, &north, &shop::Later, options).await.unwrap();
        write.commit().await.unwrap();
        // Gộp ngược lại dưới gốc của `a`: mọi dòng của `a` như trước khi tách.
        let root = OrgId::from_uuid(a.id().as_uuid());
        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        // Bản cài đặt đã chép khi tách: cùng khoá chính ở khách nhận, bỏ qua.
        assert_eq!(table(&plan, "shop_settings")["existing"], json!(1));
        // Khoá là tên chứ không phải ID: kế hoạch nói rõ giá trị của khách nhận ở lại.
        let natural: Vec<&Value> = plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|warning| warning["code"] == "relocation_rows_existing")
            .map(|warning| &warning["table"])
            .collect();
        assert!(natural.contains(&&json!("shop_settings")), "{natural:?}");
        // Cả hai khách cùng có dòng cho một tên miền (mỗi khách một dòng): gộp giữ dòng mạnh hơn
        // (verified > pending > failed / revoked) thay vì vi phạm unique `(domain, tenant_id)` và lặp lỗi mãi.
        let claims = [
            ("shared.test", north.id(), "verified"),
            ("shared.test", a.id(), "revoked"),
            ("waiting.test", north.id(), "failed"),
            ("waiting.test", a.id(), "pending"),
            ("north-only.test", north.id(), "pending"),
        ];
        for (domain, owner, status) in claims {
            let now = autoxide_kernel::time::Timestamp::now();
            let columns = [
                "id",
                "tenant_id",
                "domain",
                "status",
                "verification_token",
                "check_failures",
                "created_at",
                "updated_at",
            ];
            let values = vec![
                Uuid::now_v7().into(),
                owner.as_uuid().into(),
                domain.into(),
                status.into(),
                Uuid::now_v7().simple().to_string().into(),
                0i32.into(),
                now.into(),
                now.into(),
            ];
            insert(app.database(), "kernel_tenant_domains", &columns, values).await;
        }
        // CORS theo tên miền theo chủ của tên miền: trước khi gộp `shared.test` của
        // `a-north`, trang trên đó không gọi được cho `a`; gộp xong (dời tên miền) thì được ngay.
        app.registry().invalidate_domain("shared.test");
        let from_shared = || async {
            app.get("/api/v1/kernel/client-config")
                .header("autoxide-tenant", "a")
                .header("origin", "https://shared.test")
                .unchecked()
                .send()
                .await
                .unwrap()
        };
        let refused = from_shared().await;
        assert_eq!(refused.json()["code"], "tenant_origin_mismatch", "{}", refused.json());
        // Một khách con của `a-north` (đường dẫn cây = đường dẫn của `a-north` + id của nó): gộp xong thì thành con
        // của `a`, đường dẫn đổi theo.
        let north_path: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT path FROM kernel_tenants WHERE id = :id")
            .bind("id", north.id().as_uuid())
            .all()
            .await
            .unwrap();
        let kid = Uuid::now_v7();
        let now = autoxide_kernel::time::Timestamp::now();
        let columns = ["id", "slug", "name", "status", "parent_id", "placement_id", "created_at", "updated_at", "path"];
        let values = vec![
            kid.into(),
            "north-kid".into(),
            "North kid".into(),
            "active".into(),
            north.id().as_uuid().into(),
            north.placement().as_uuid().into(),
            now.into(),
            now.into(),
            format!("{}{}", north_path[0].0, kid.simple()).into(),
        ];
        insert(app.database(), "kernel_tenants", &columns, values).await;
        let below_north = app.registry().tenant_descendants(north.id()).await.unwrap();
        assert_eq!(below_north.iter().map(|child| child.id.as_uuid()).collect::<Vec<_>>(), [kid]);
        let started = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        let below_a = app.registry().tenant_descendants(a.id()).await.unwrap();
        let adopted = below_a.iter().find(|child| child.id.as_uuid() == kid).unwrap();
        assert_eq!((adopted.parent_id, adopted.depth), (a.id(), 1), "{below_a:?}");
        assert!(app.registry().tenant_descendants(north.id()).await.unwrap().is_empty());
        let allowed = from_shared().await;
        assert_eq!(
            allowed.status_code(),
            autoxide_testkit::http::StatusCode::OK,
            "{}",
            allowed.json()
        );
        assert_eq!(allowed.header("access-control-allow-origin"), "https://shared.test");
        assert_eq!(dump(&main, a.id()).await, before);
        let select = Query::select()
            .columns(["domain", "status", "tenant_id", "org_id"].map(Alias::new))
            .from(Alias::new("kernel_tenant_domains"))
            .order_by(Alias::new("domain"), sea_orm::sea_query::Order::Asc)
            .to_owned();
        let rows: Vec<(String, String, Uuid, Option<Uuid>)> = app
            .database()
            .write()
            .query_all(&select)
            .await
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row.try_get("", "domain").unwrap(),
                    row.try_get("", "status").unwrap(),
                    row.try_get("", "tenant_id").unwrap(),
                    row.try_get("", "org_id").unwrap(),
                )
            })
            .collect();
        // Tên miền của cả khách `a-north` theo nút gốc cũ của nó (nay là một nút của `a`), không thành của cả `a`; dòng
        // sẵn của `a` giữ nguyên.
        let a_id = a.id().as_uuid();
        let north_unit = Some(seeded.north.as_uuid());
        assert_eq!(
            rows,
            vec![
                ("north-only.test".to_owned(), "pending".to_owned(), a_id, north_unit),
                ("shared.test".to_owned(), "verified".to_owned(), a_id, north_unit),
                ("waiting.test".to_owned(), "pending".to_owned(), a_id, None),
            ]
        );
        for left in ["shop_items", "shop_settings", "shop_jobs", "shop_events", "kernel_user_flags"]
        {
            assert_eq!(count(&spare, left, north.id()).await, 0, "{left}");
        }
        let failed = "SELECT COUNT(*) FROM kernel_jobs WHERE kind = 'kernel.later_test' AND failed_at IS NOT NULL";
        let failed: Vec<(i64,)> = autoxide_testkit::all_tenants(&spare).read().sql(failed).all().await.unwrap();
        assert_eq!(failed, [(1,)], "the merged tenant's job is dead-lettered, never run under it");
        let gone = app.tenant("a-north").await;
        assert!(gone.is_err() || gone.unwrap().status().as_str() == "merged");
        let _ = seeded.south;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn split_dry_run_reports_conflicts_and_merge_unique_conflict_fails() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let main = a.database().clone();
        // Ghi chú ở nút `north` trỏ món của `south`: dòng đi trỏ dòng ở lại.
        let cup: Uuid = {
            let select = Query::select()
                .column(Alias::new("id"))
                .from(Alias::new("shop_items"))
                .and_where(Expr::col(Alias::new("name")).eq("cup"))
                .to_owned();
            main.write().query_one(&select).await.unwrap().unwrap().try_get("", "id").unwrap()
        };
        let note = Uuid::now_v7();
        insert(
            &main,
            "shop_notes",
            &["id", "tenant_id", "org_id", "item_id"],
            vec![note.into(), a.id().as_uuid().into(), seeded.north.as_uuid().into(), cup.into()],
        )
        .await;
        let plan =
            serde_json::to_value(service.plan(&split(seeded.north), Language::En).await.unwrap())
                .unwrap();
        assert_eq!(plan["ready"], json!(false));
        let conflict = &plan["conflicts"][0];
        assert_eq!(conflict["table"], json!("shop_notes"), "{plan}");
        assert_eq!(conflict["code"], json!("reference"));
        assert_eq!(conflict["rows"], json!([note.to_string()]));
        // Chạy thật: lượt `failed` kèm báo cáo, khách vẫn phục vụ.
        let refused = service.start(Actor::system(), &split(seeded.north), None, false).await;
        assert_eq!(refused.unwrap_err().code(), "tenancy.relocation_conflict");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        let delete = Query::delete().from_table(Alias::new("shop_notes")).to_owned();
        main.write().execute(&delete).await.unwrap();

        // Tách xong, `a` tạo món trùng tên với món đã đi: gộp lại bị chặn, liệt kê dòng.
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        insert(
            &main,
            "shop_items",
            &["id", "tenant_id", "org_id", "name"],
            vec![
                Uuid::now_v7().into(),
                a.id().as_uuid().into(),
                seeded.south.as_uuid().into(),
                "kettle".into(),
            ],
        )
        .await;
        let root = OrgId::from_uuid(a.id().as_uuid());
        let plan =
            serde_json::to_value(service.plan(&merge(root), Language::En).await.unwrap()).unwrap();
        let unique: Vec<&Value> = plan["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|conflict| conflict["code"] == json!("unique"))
            .collect();
        assert_eq!(unique.len(), 1, "{plan}");
        assert_eq!(unique[0]["table"], json!("shop_items"));
        assert_eq!(unique[0]["count"], json!(1));
        let refused = service.start(Actor::system(), &merge(root), None, false).await;
        assert_eq!(refused.unwrap_err().code(), "tenancy.relocation_conflict");
        // Khách không phải nút trong cây, cùng database, khách không có: lý do chặn rõ.
        let mut wrong = split(OrgId::from_uuid(Uuid::now_v7()));
        wrong.slug = Some("a-x".to_owned());
        let plan = serde_json::to_value(service.plan(&wrong, Language::En).await.unwrap()).unwrap();
        let codes: Vec<&str> = plan["blocking"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["code"].as_str().unwrap())
            .collect();
        assert!(codes.contains(&"tenancy.relocation_org_invalid"), "{codes:?}");
        let mut same = split(seeded.south);
        same.slug = Some("a-south".to_owned());
        same.placement = Some("main".to_owned());
        let plan = serde_json::to_value(service.plan(&same, Language::En).await.unwrap()).unwrap();
        let codes: Vec<&str> = plan["blocking"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["code"].as_str().unwrap())
            .collect();
        assert!(codes.contains(&"tenancy.relocation_same_database"), "{codes:?}");
        let mut empty = split(seeded.south);
        empty.reason = " ".to_owned();
        assert_eq!(
            service.plan(&empty, Language::En).await.unwrap_err().code(),
            "validation_failed"
        );
    })
    .await
    .unwrap();
}
