//! Module mẫu `docs` có đủ dạng bảng mà lượt tách / gộp từng làm mất dữ liệu im lặng khi không khai: bảng cha có
//! `org_id`; bảng con và cháu chỉ có `tenant_id` và id cha (không khoá ngoại nên kế hoạch không tự thấy); bảng nối; nhãn
//! dùng chung; bảng một dòng mỗi khách (khoá chính `tenant_id`, hay `id` cộng unique `tenant_id`); bảng tạm.
//!
//! - Không khai: lượt bị chặn ở kế hoạch, lúc bắt đầu và bước đóng băng; không khách nào đổi.
//! - Khai: tách rồi gộp lại giữ đủ mọi dòng, bảng một dòng theo đúng luật khai, chép chạy lại không gộp hai lần.

use super::docs::*;
use super::*;
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::{OnSplit, Relocation};
use autoxide_testkit::relocation_violations;
use std::sync::atomic::Ordering;

/// Bảng không khai mà kernel không chắc: kế hoạch chặn cả lượt tách lẫn gộp, nêu đúng module và bảng; bắt đầu bị từ
/// chối; không gì đổi. Bảng có `org_id`, hàng đợi và bảng phụ của kernel (`docs_throttle`) không bị nêu.
#[tokio::test]
async fn undeclared_tables_block_split_and_merge() {
    TestDatabase::run(async |test| {
        // `c` ở database riêng: gộp vào `a` được (hai khách phải ở hai database).
        let builder = TestApp::builder(test).module(Docs::new(|_| Relocation::new()));
        let app = app_built(builder.tenant_dedicated("c"), Shop::default()).await;
        let seeded = seed(&app).await;
        seed_docs(&app, &seeded).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let joins = RelocationInput::new(RelocationKind::Merge, "c", "Joins.")
            .into(Some("a".to_owned()))
            .under_org(Some(a.id().as_uuid()));
        for input in [split(seeded.north), joins] {
            let plan = service.plan(&input, Language::En).await.unwrap();
            assert!(!plan.ready);
            let blocker = plan
                .blocking
                .iter()
                .find(|blocker| blocker.code == "tenancy.relocation_table_undeclared")
                .unwrap_or_else(|| panic!("{:?}", plan.blocking));
            assert!(blocker.message.contains("`docs`"), "{}", blocker.message);
            assert!(blocker.message.contains(&format!("lost: {UNSURE}. ")), "{}", blocker.message);
            assert!(blocker.message.contains("Manifest::relocation"), "{}", blocker.message);
        }
        let refused = service.start(Actor::system(), &split(seeded.north), None, false).await;
        assert_eq!(refused.unwrap_err().code(), "tenancy.relocation_table_undeclared");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        assert_eq!(count(a.database(), "docs_revision", a.id()).await, 6);
        // Tiếng Việt: có bản dịch, đủ tham số.
        let plan = service.plan(&split(seeded.north), Language::Vi).await.unwrap();
        assert!(plan.blocking[0].message.contains(UNSURE), "{:?}", plan.blocking);
        assert!(plan.blocking[0].message.contains("chưa khai"), "{:?}", plan.blocking);

        let violations = relocation_violations(&app).await.unwrap();
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains(UNSURE), "{violations:?}");
        // Đồ thử báo lỗi nêu lý do thay vì chạy.
        let error = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap_err();
        assert!(error.to_string().contains("docs_revision"), "{error}");
    })
    .await
    .unwrap();
}

/// Bản mới của module (thêm bảng không khai) triển khai giữa kế hoạch và bước đóng băng: lượt dừng, khách phục vụ lại.
#[tokio::test]
async fn undeclared_table_after_the_plan_stops_the_run_at_the_freeze() {
    TestDatabase::run(async |test| {
        let app = docs_app(test, Docs::new(declared)).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let create =
            "CREATE TABLE docs_late (id VARCHAR(40) PRIMARY KEY, tenant_id VARCHAR(40) NOT NULL)";
        for (_, _, database) in app.registry().databases().await.unwrap() {
            database.write().execute_unprepared(create).await.unwrap();
        }
        let run = service.run(started.id, "test").await.unwrap();
        assert_eq!(run.state, "failed");
        assert!(run.error.unwrap().starts_with("tenancy.relocation_table_undeclared"));
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Khai đủ: tách mang theo cha, con, cháu, dòng nối và nhãn nhánh dùng; phần còn lại ở nguyên; gộp ngược trả đúng dữ
/// liệu cũ. Bảng một dòng: `docs_state` giữ dòng khách nhận, `docs_totals` cộng dồn, `docs_home` giữ dòng khách nhận và
/// bỏ dòng con của khách bị gộp. Khách khác cùng database không đổi gì.
#[tokio::test]
async fn declared_tables_travel_whole_and_come_back() {
    TestDatabase::run(async |test| {
        let docs = Docs::new(declared);
        let hook = docs.totals.clone();
        let app = docs_app(test, docs).await;
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
        let seeded = seed(&app).await;
        seed_docs(&app, &seeded).await;
        let a = tenant(&app, "a").await;
        let (main, a_id) = (a.database().clone(), a.id());
        let tables = ["docs_page", "docs_revision", "docs_comment", "docs_tag"];
        let mut before = Vec::new();
        for table in tables {
            before.push(names(&main, table, a_id).await);
        }

        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let (spare, n) = (north.database().clone(), north.id());
        assert_eq!(names(&spare, "docs_page", n).await, ["north", "shop"]);
        for table in ["docs_revision", "docs_comment"] {
            assert_eq!(
                names(&spare, table, n).await,
                ["north-v1", "north-v2", "shop-v1", "shop-v2"]
            );
            assert_eq!(names(&main, table, a_id).await, ["south-v1", "south-v2"]);
        }
        assert_eq!(count(&spare, "docs_page_tag", n).await, 2);
        assert_eq!(count(&main, "docs_page_tag", a_id).await, 1);
        // Nhãn nhánh dùng: chép; khách nguồn giữ đủ nhãn.
        assert_eq!(names(&spare, "docs_tag", n).await, ["shared"]);
        assert_eq!(names(&main, "docs_tag", a_id).await, ["shared", "southern", "unused"]);
        // Một dòng mỗi khách: `Copy` chép, `Stay` ở lại; bảng tạm ở lại.
        assert_eq!(names(&spare, "docs_state", n).await, ["a-state"]);
        assert_eq!(published(&spare, n).await, Vec::<i64>::new());
        for table in ["docs_home", "docs_home_block", "docs_draft"] {
            assert_eq!(count(&spare, table, n).await, 0, "{table}");
            assert_eq!(count(&main, table, a_id).await, 1, "{table}");
        }
        // Không dòng nào ở database mới mang ID khách cũ, và ngược lại.
        for table in tables {
            assert_eq!(count(&spare, table, a_id).await, 0, "{table}");
            assert_eq!(count(&main, table, n).await, 0, "{table}");
        }

        // Khách mới sống riêng: đổi trạng thái, có tổng, trang chủ và bản nháp của mình.
        let update = Query::update()
            .table(Alias::new("docs_state"))
            .value(Alias::new("name"), "north-state")
            .and_where(Expr::col(Alias::new("tenant_id")).eq(n.as_uuid()))
            .to_owned();
        spare.write().execute(&update).await.unwrap();
        totals(&spare, n.as_uuid(), 7).await;
        let home = add(&spare, "docs_home", n.as_uuid(), None, "north-home").await;
        let block = add(&spare, "docs_home_block", n.as_uuid(), Some(home), "north-block").await;
        add(&spare, "docs_home_item", n.as_uuid(), Some(block), "north-item").await;
        let free = add(&spare, "docs_home_block", n.as_uuid(), None, "north-free").await;
        add(&spare, "docs_home_item", n.as_uuid(), Some(free), "north-free-item").await;
        add(&spare, "docs_draft", n.as_uuid(), None, "north-draft").await;

        // Kế hoạch gộp nói rõ dòng nào bị bỏ, dòng nào được gộp.
        let service = app.api::<TenantRelocations>().unwrap();
        let root = OrgId::from_uuid(a_id.as_uuid());
        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let action = |name: &str| {
            let table = plan.tables.iter().find(|table| table.table == name).unwrap();
            (table.policy.as_str(), table.action.as_str(), table.rows, table.existing)
        };
        assert_eq!(action("docs_state"), ("one_per_tenant", "drop", 1, 1));
        assert_eq!(action("docs_totals"), ("one_per_tenant", "combine", 1, 1));
        assert_eq!(action("docs_home"), ("one_per_tenant", "drop", 1, 1));
        // Khối và mục đi theo trang chủ bị bỏ; khối tự do và mục của nó vẫn sang.
        assert_eq!(action("docs_home_block"), ("follow_parent", "move", 1, 0));
        assert_eq!(action("docs_home_item"), ("follow_parent", "move", 1, 0));
        let dropped: Vec<&str> = plan
            .warnings
            .iter()
            .filter(|warning| warning.code == "relocation_rows_dropped")
            .map(|warning| warning.table.as_str())
            .collect();
        assert_eq!(dropped, ["docs_state", "docs_home", "docs_home_block", "docs_home_item"]);
        assert_eq!(hook.calls.load(Ordering::SeqCst), 0, "the plan asks no module to write");

        app.merge_tenant("a-north", "a", root).await.unwrap();
        for (table, before) in tables.iter().zip(&before) {
            assert_eq!(&names(&main, table, a_id).await, before, "{table}");
        }
        assert_eq!(count(&main, "docs_page_tag", a_id).await, 3);
        assert_eq!(names(&main, "docs_state", a_id).await, ["a-state"]);
        assert_eq!(published(&main, a_id).await, [107]);
        let kept = ["part-100", "part-7", "shared"].map(str::to_owned).to_vec();
        assert_eq!(parts(&main, a_id).await, (kept, 0));
        assert_eq!(names(&main, "docs_home", a_id).await, ["a-home"]);
        assert_eq!(names(&main, "docs_home_block", a_id).await, ["a-block", "north-free"]);
        assert_eq!(names(&main, "docs_home_item", a_id).await, ["north-free-item"]);
        assert_eq!(names(&main, "docs_draft", a_id).await, ["a-draft"]);
        assert_eq!(hook.calls.load(Ordering::SeqCst), 1);
        // Khách đã gộp không còn dòng nào; dấu của lượt gộp đã xoá; khách `b` nguyên vẹn.
        for table in UNSURE.split(", ").chain(["docs_page"]) {
            assert_eq!(count(&spare, table, n).await, 0, "{table}");
            assert_eq!(count(&main, table, n).await, 0, "{table}");
        }
        assert_eq!(count(&main, "kernel_relocation_merges", a_id).await, 0);
        let b = tenant(&app, "b").await.id();
        assert_eq!(names(&main, "docs_state", b).await, ["b-state"]);
        assert_eq!(published(&main, b).await, [9]);
    })
    .await
    .unwrap();
}

/// Khách nhận chưa có dòng: dòng của khách bị gộp sang (kèm dòng con), module không được hỏi — cả khi bước chép chạy lại
/// sau khi đã commit (lúc đó khách nhận đã có dòng do chính lượt này chép).
#[tokio::test]
async fn row_moves_when_the_receiving_tenant_has_none() {
    TestDatabase::run(async |test| {
        let docs = Docs::new(declared);
        let hook = docs.totals.clone();
        let app = docs_app(test, docs).await;
        let seeded = seed(&app).await;
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let (spare, n) = (north.database().clone(), north.id().as_uuid());
        state(&spare, n, "north-state").await;
        totals(&spare, n, 7).await;
        let home = add(&spare, "docs_home", n, None, "north-home").await;
        add(&spare, "docs_home_block", n, Some(home), "north-block").await;

        let run = merge_until(&app, "copied").await;
        rewind(&app, run, "frozen").await;
        let service = app.api::<TenantRelocations>().unwrap();
        assert_eq!(service.run(run, "again").await.unwrap().state, "done");
        let a = tenant(&app, "a").await;
        assert_eq!(names(a.database(), "docs_state", a.id()).await, ["north-state"]);
        assert_eq!(published(a.database(), a.id()).await, [7]);
        assert_eq!(names(a.database(), "docs_home", a.id()).await, ["north-home"]);
        assert_eq!(names(a.database(), "docs_home_block", a.id()).await, ["north-block"]);
        assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    })
    .await
    .unwrap();
}

/// Hai bên cùng có tổng. Lỗi máy chủ trong hook: không gì được ghi, lượt `failed`, hai khách phục vụ lại chứ không chờ
/// module được sửa. Bước chép đã commit mà chạy lại, kể cả từ sau bước kiểm: không cộng lần hai, không chép lại phần
/// module đã trỏ đi hay xoá, số dòng báo lại như cũ.
#[tokio::test]
async fn totals_are_combined_exactly_once() {
    TestDatabase::run(async |test| {
        let docs = Docs::new(declared);
        let hook = docs.totals.clone();
        let app = docs_app(test, docs).await;
        let seeded = seed(&app).await;
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let a = tenant(&app, "a").await;
        let (main, a_id) = (a.database().clone(), a.id());
        // Bản sao đọc trễ ở database của khách nhận, từ trước khi nó có dòng: lượt gộp phải thấy bản vừa commit.
        test.freeze_reads(&main).await.unwrap();
        totals(&main, a_id.as_uuid(), 100).await;
        totals(north.database(), north.id().as_uuid(), 7).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run = merge_until(&app, "frozen").await;

        hook.fail.store(2, Ordering::SeqCst);
        let failed = service.step(run, "test").await.unwrap();
        assert_eq!(failed.state, "failed");
        assert!(failed.error.unwrap().contains("the database went away"));
        assert_eq!(published(&main, a_id).await, [100]);
        assert_eq!(count(&main, "docs_totals_part", a_id).await, 2);
        assert_eq!(count(&main, "kernel_relocation_merges", a_id).await, 0);
        for slug in ["a", "a-north"] {
            assert_eq!(tenant(&app, slug).await.status().as_str(), "active", "{slug}");
        }

        hook.fail.store(0, Ordering::SeqCst);
        let run = merge_until(&app, "frozen").await;
        let copied = service.step(run, "test").await.unwrap();
        assert_eq!(copied.state, "copied");
        assert_eq!(published(&main, a_id).await, [107]);
        assert_eq!(hook.calls.load(Ordering::SeqCst), 2);

        rewind(&app, run, "frozen").await;
        let again = service.step(run, "other").await.unwrap();
        assert_eq!(again.tables, copied.tables);
        assert_eq!(service.step(run, "other").await.unwrap().state, "verified");
        rewind(&app, run, "frozen").await;
        assert_eq!(service.run(run, "other").await.unwrap().state, "done");
        assert_eq!(published(&main, a_id).await, [107]);
        assert_eq!(hook.calls.load(Ordering::SeqCst), 2, "not asked again");
        let kept = ["part-100", "part-7", "shared"].map(str::to_owned).to_vec();
        assert_eq!(parts(&main, a_id).await, (kept, 0));
        assert_eq!(count(&main, "kernel_relocation_merges", a_id).await, 0);
    })
    .await
    .unwrap();
}

/// Module từ chối gộp dòng (lỗi có mã riêng): không dòng nào sang, lượt `failed` với đúng mã đó, hai khách phục vụ lại.
#[tokio::test]
async fn module_refusal_ends_the_merge_with_nothing_copied() {
    TestDatabase::run(async |test| {
        let docs = Docs::new(declared);
        let hook = docs.totals.clone();
        let app = docs_app(test, docs).await;
        let seeded = seed(&app).await;
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let a = tenant(&app, "a").await;
        totals(a.database(), a.id().as_uuid(), 100).await;
        totals(north.database(), north.id().as_uuid(), 7).await;
        hook.fail.store(1, Ordering::SeqCst);
        let run = merge_until(&app, "failed").await;
        let service = app.api::<TenantRelocations>().unwrap();
        let error = service.get(run).await.unwrap().error.unwrap();
        assert!(error.starts_with("docs.totals_frozen"), "{error}");
        assert_eq!(count(a.database(), "shop_items", a.id()).await, 1, "only `south`");
        assert_eq!(published(a.database(), a.id()).await, [100]);
        assert_eq!(published(north.database(), north.id()).await, [7]);
        for slug in ["a", "a-north"] {
            assert_eq!(tenant(&app, slug).await.status().as_str(), "active", "{slug}");
        }
    })
    .await
    .unwrap();
}

/// Bảng một dòng mỗi khách khai như bảng thường (`stay`): hai bên cùng có dòng là xung đột của kế hoạch — trước đây khoá
/// chính `tenant_id` thì dòng của khách bị gộp mất im lặng, unique `tenant_id` thì lượt hỏng sau khi đã đóng băng. Khách
/// nhận ghi dòng sau kế hoạch: bước đóng băng chặn.
#[tokio::test]
async fn one_row_table_declared_as_rows_is_a_conflict() {
    TestDatabase::run(async |test| {
        let declare: Declare = |totals| {
            let _ = totals;
            Relocation::new()
                .by_org(&["docs_page"])
                .follow("docs_revision", "parent_id", "docs_page")
                .follow("docs_comment", "parent_id", "docs_revision")
                .follow("docs_page_tag", "page_id", "docs_page")
                .copy_on_split(&["docs_tag"])
                .stay(&["docs_state", "docs_totals", "docs_home"])
                .stay(&["docs_home_block", "docs_home_item", "docs_totals_part"])
                .ephemeral(&["docs_draft"])
        };
        let app = docs_app(test, Docs::new(declare)).await;
        let violations = relocation_violations(&app).await.unwrap();
        assert_eq!(violations.len(), 3, "{violations:?}");
        for (violation, table) in violations.iter().zip(["docs_home", "docs_state", "docs_totals"])
        {
            assert!(violation.contains(&format!("`{table}` holds one row")), "{violation}");
        }
        let seeded = seed(&app).await;
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let a = tenant(&app, "a").await;
        let (n, t) = (north.id().as_uuid(), a.id().as_uuid());
        state(north.database(), n, "north-state").await;
        add(north.database(), "docs_home", n, None, "north-home").await;
        let service = app.api::<TenantRelocations>().unwrap();
        let root = OrgId::from_uuid(t);
        assert!(service.plan(&merge(root), Language::En).await.unwrap().ready);
        let started = service.start(Actor::system(), &merge(root), None, false).await.unwrap();

        state(a.database(), t, "a-state").await;
        add(a.database(), "docs_home", t, None, "a-home").await;
        let run = service.run(started.id, "test").await.unwrap();
        assert_eq!(run.state, "failed");
        let error = run.error.unwrap();
        assert!(error.starts_with("tenancy.relocation_conflict_after_plan"), "{error}");
        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        let found: Vec<(&str, &str)> = plan
            .conflicts
            .iter()
            .map(|conflict| (conflict.table.as_str(), conflict.code.as_str()))
            .collect();
        assert_eq!(found, [("docs_state", "one_per_tenant"), ("docs_home", "one_per_tenant")]);
        assert_eq!(names(north.database(), "docs_state", north.id()).await, ["north-state"]);
    })
    .await
    .unwrap();
}

/// Khai sai: bảng nhiều dòng khai một dòng mỗi khách (gộp sẽ bỏ dòng) chặn lượt; bảng không có thật bị đồ thử nêu.
#[tokio::test]
async fn wrong_declarations_are_reported() {
    TestDatabase::run(async |test| {
        let declare: Declare = |totals| {
            declared(totals).one_per_tenant(&["docs_page_extra"], OnSplit::Stay).sealed(
                "docs_pages",
                "secret",
                "docs.secret",
                "id",
            )
        };
        let app = docs_app(test, Docs::new(declare)).await;
        let violations = relocation_violations(&app).await.unwrap();
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(violations[1].contains("sealed column of `docs_pages`"), "{violations:?}");
        assert!(violations[0].contains("`docs_page_extra`"), "{violations:?}");
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let declare: Declare = |totals| {
            Relocation::new()
                .by_org(&["docs_page"])
                .follow("docs_revision", "parent_id", "docs_page")
                .follow("docs_comment", "parent_id", "docs_revision")
                .follow("docs_page_tag", "page_id", "docs_page")
                .one_per_tenant(&["docs_tag"], OnSplit::Copy)
                .one_per_tenant_combined("docs_totals", OnSplit::Stay, totals)
                .follow("docs_totals_part", "totals_id", "docs_totals")
                .one_per_tenant(&["docs_state", "docs_home"], OnSplit::Stay)
                .follow("docs_home_block", "parent_id", "docs_home")
                .follow("docs_home_item", "parent_id", "docs_home_block")
                .ephemeral(&["docs_draft"])
        };
        let app = docs_app(test, Docs::new(declare)).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&split(seeded.north), Language::En).await.unwrap();
        let codes: Vec<&str> = plan.blocking.iter().map(|why| why.code.as_str()).collect();
        assert_eq!(codes, ["tenancy.relocation_not_one_per_tenant"]);
        assert!(plan.blocking[0].message.contains("`docs_tag`"), "{:?}", plan.blocking);
        assert_eq!(relocation_violations(&app).await.unwrap(), [plan.blocking[0].message.clone()]);
    })
    .await
    .unwrap();
}

/// Cột hay bảng cha khai sai: chặn lượt, nêu hết trong một lần, giống nhau trên cả hai database (SQLite đọc tên cột lạ
/// thành chuỗi: không chặn thì điều kiện khớp 0 dòng, cha đi mà con ở lại im lặng).
#[tokio::test]
async fn declarations_naming_what_does_not_exist_block_the_run() {
    TestDatabase::run(async |test| {
        let declare: Declare = |_| {
            Relocation::new()
                .by_org(&["docs_page", "docs_tag"])
                .follow("docs_revision", "page_idd", "docs_page")
                .follow("docs_comment", "parent_id", "docs_revisions")
                .follow("docs_page_tag", "page_id", "docs_page")
                // Bảng cha được tạo sau bảng con; và hai bảng đi theo nhau.
                .follow("docs_state", "tenant_id", "docs_home")
                .follow("docs_home_block", "parent_id", "docs_home_item")
                .follow("docs_home_item", "parent_id", "docs_home_block")
                .stay(&["docs_totals", "docs_home", "docs_totals_part"])
                .ephemeral(&["docs_draft"])
                .sealed("docs_draft", "secret", "docs.secret", "id")
        };
        let app = docs_app(test, Docs::new(declare)).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&split(seeded.north), Language::En).await.unwrap();
        let blocking: Vec<(&str, &str)> =
            plan.blocking.iter().map(|why| (why.code.as_str(), why.message.as_str())).collect();
        let (code, message) = blocking[0];
        assert_eq!(code, "tenancy.relocation_columns_invalid", "{blocking:?}");
        let columns =
            "docs_draft.secret, docs_revision.page_idd, docs_revisions.id, docs_tag.org_id. ";
        assert!(message.contains(columns), "{message}");
        let led: Vec<&str> = blocking[1..]
            .iter()
            .map(|(code, message)| {
                assert_eq!(*code, "tenancy.relocation_parent_invalid");
                message.split('`').nth(1).unwrap()
            })
            .collect();
        assert_eq!(led, ["docs_home_block", "docs_home_item", "docs_state"]);
        assert!(plan.tables.is_empty(), "nothing is counted from wrong declarations");
        let violations = relocation_violations(&app).await.unwrap();
        for (_, message) in &blocking {
            assert!(violations.iter().any(|violation| violation == message), "{violations:?}");
        }
    })
    .await
    .unwrap();
}

/// `docs` mà luật bắt giữ các khối của trang chủ; trang chủ khai giữ dòng khách nhận.
struct Retained;

impl Module for Retained {
    fn manifest(&self) -> Manifest {
        Docs::new(declared).manifest().retained_tables(["docs_home_item"])
    }
}

#[tokio::test]
async fn retained_rows_never_follow_a_row_a_merge_can_drop() {
    TestDatabase::run(async |test| {
        let app = app_built(TestApp::builder(test).module(Retained), Shop::default()).await;
        let violations = relocation_violations(&app).await.unwrap();
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].starts_with("Table `docs_home_item` is retained"), "{violations:?}");
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let refused = service.start(Actor::system(), &split(seeded.north), None, false).await;
        assert_eq!(refused.unwrap_err().code(), "tenancy.relocation_retained_follower");
    })
    .await
    .unwrap();
}

/// Hook bỏ qua một lỗi của database rồi trả `Ok`: ở Postgres transaction đã hỏng, lượt kết thúc và hai khách phục vụ lại
/// thay vì chép đi chép lại mãi; ở SQLite câu lỗi không hỏng transaction, lượt gộp xong đúng số.
#[tokio::test]
async fn swallowed_database_error_never_leaves_the_tenants_frozen() {
    TestDatabase::run(async |test| {
        let docs = Docs::new(declared);
        let hook = docs.totals.clone();
        let app = docs_app(test, docs).await;
        let seeded = seed(&app).await;
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let a = tenant(&app, "a").await;
        totals(a.database(), a.id().as_uuid(), 100).await;
        totals(north.database(), north.id().as_uuid(), 7).await;
        hook.fail.store(3, Ordering::SeqCst);
        let run = merge_until(&app, "frozen").await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.run(run, "test").await.unwrap();
        let total = published(a.database(), a.id()).await;
        match a.database().write().get_database_backend() {
            sea_orm::DatabaseBackend::Postgres => {
                assert_eq!((run.state.as_str(), total), ("failed", vec![100]));
            }
            _ => assert_eq!((run.state.as_str(), total), ("done", vec![107])),
        }
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}
