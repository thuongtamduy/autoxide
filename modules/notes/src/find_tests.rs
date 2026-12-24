//! Tìm kiếm chung (`GET /api/v1/kernel/find`) với `notes.note`: đúng những ghi chú người gọi thấy trong danh sách, không
//! lộ ghi chú của chi nhánh, khách hay người khác. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::find::{FinderSource as _, SearchQuery};
use autoxide_kernel::tenancy::{CallerScope, OrgId, UnitScope};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::permissions::NOTES_READ;
use crate::share_tests::{READ, WRITE, app, call, choose_for_key, create, member, share};

/// Tiêu đề các ghi chú `who` tìm thấy, sắp theo chữ; `None` khi `notes.note` không trả lời được.
async fn found(app: &TestApp, who: &str, query: &str) -> Option<Vec<String>> {
    let (status, body) = call(app, "GET", &format!("/kernel/find?{query}"), who, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    if !body["data"]["incomplete"].as_array().unwrap().is_empty() {
        return None;
    }
    let groups = body["data"]["groups"].as_array().unwrap();
    let mut titles: Vec<String> = groups
        .iter()
        .filter(|group| group["kind"] == "notes.note")
        .flat_map(|group| group["items"].as_array().unwrap())
        .map(|item| item["title"].as_str().unwrap().to_owned())
        .collect();
    titles.sort();
    Some(titles)
}

fn some(titles: &[&str]) -> Option<Vec<String>> {
    Some(titles.iter().map(|title| (*title).to_owned()).collect())
}

#[tokio::test]
async fn tim_dung_pham_vi_va_ghi_chu_duoc_chia() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let shared = create(&app, "north", "Kế hoạch A", tree.a).await;
        create(&app, "north", "Kế hoạch A2", tree.a).await;
        create(&app, "south", "Kế hoạch B", tree.b).await;
        create(&app, "member", "Kế hoạch của tôi", tree.b).await;
        let trashed = create(&app, "north", "Kế hoạch bỏ", tree.a).await;
        call(&app, "DELETE", &format!("/notes/{trashed}"), "north", None).await;

        // Không phân biệt hoa thường và dấu; không có ghi chú trong thùng rác, không có ghi chú nhánh khác.
        assert_eq!(found(&app, "north", "q=ke+hoach").await, some(&["Kế hoạch A", "Kế hoạch A2"]));
        let south = ["Kế hoạch B", "Kế hoạch của tôi"];
        assert_eq!(found(&app, "south", "q=KE+HOACH").await, some(&south));
        assert_eq!(found(&app, "member", "q=ke+hoach").await, some(&["Kế hoạch của tôi"]));
        // Key chỉ bản ghi đã chọn: chưa chọn gì thì không thấy gì; người không có quyền cũng vậy.
        for who in ["key", "nobody"] {
            assert_eq!(found(&app, who, "q=ke+hoach").await, some(&[]), "{who}");
        }
        let member = Uuid::from_u128(3);
        let (status, body) = share(&app, "north", &shared, "user", member, "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        choose_for_key(&app, &tree, &shared, "viewer").await;
        assert_eq!(
            found(&app, "member", "q=ke+hoach").await,
            some(&["Kế hoạch A", "Kế hoạch của tôi"])
        );
        assert_eq!(found(&app, "key", "q=ke+hoach").await, some(&["Kế hoạch A"]));

        // Đơn vị đang hỏi thu hẹp cả ghi chú được chia; đơn vị ngoài phạm vi thì không có gì.
        let at = |org: OrgId| format!("q=ke+hoach&org_id={}", org.as_uuid());
        assert_eq!(found(&app, "south", &at(tree.b)).await, some(&south));
        assert_eq!(found(&app, "north", &at(tree.b)).await, some(&[]));
        assert_eq!(found(&app, "member", &at(tree.b)).await, some(&["Kế hoạch của tôi"]));
        // API key có rào nút A: ghi chú được chia ở nhánh B vẫn ngoài rào, `own` chỉ thấy của mình.
        assert_eq!(found(&app, "fenced", "q=ke+hoach").await, some(&["Kế hoạch A", "Kế hoạch A2"]));
        assert_eq!(found(&app, "fenced_own", "q=ke+hoach").await, some(&[]));
        // `%` và `_` là chữ thường, `limit` được giữ.
        assert_eq!(found(&app, "north", "q=%25%25").await, some(&[]));
        assert_eq!(found(&app, "north", "q=ke+hoach&limit=1").await.unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Tìm trúng là lộ tiêu đề: thiếu `notes.read_personal` (hay có mà phiên chưa xác nhận lại) thì chỉ tìm ghi chú của mình.
#[tokio::test]
async fn thieu_quyen_du_lieu_ca_nhan_chi_tim_ghi_chu_cua_minh() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::unstable::access::StepUp;

        let (app, tree) = app(test).await;
        create(&app, "north", "lương của north", tree.a).await;
        create(&app, "elevated", "lương của tôi", tree.a).await;
        let tenant = app.default_tenant();
        let reads = [(READ, Scope::Subtree), (WRITE, Scope::Subtree)];
        let full = [reads[0], reads[1], ("notes.read_personal", Scope::Subtree)];
        let step_up = StepUp::new(None, autoxide_kernel::time::Duration::from_mins(15))
            .with_marked(["notes.read_personal".to_owned()]);
        let query = SearchQuery::parse("luong");
        for (who, expected) in [
            (member(6, tree.a, &reads), vec!["lương của tôi"]),
            (member(6, tree.a, &full).with_step_up(step_up), vec!["lương của tôi"]),
            (member(6, tree.a, &full), vec!["lương của tôi", "lương của north"]),
        ] {
            let who = who.in_tenant(tenant.id());
            let scope = CallerScope::new(&tenant, &who, NOTES_READ, UnitScope::Accessible);
            let found = crate::find::NoteFinder.find(&scope, &query).await.unwrap();
            let titles: Vec<&str> = found.iter().map(|found| found.title.as_str()).collect();
            assert_eq!(titles, expected);
        }
        // Chữ tìm không còn gì sau khi bỏ dấu: không khớp mọi dòng.
        let who = member(6, tree.a, &full).in_tenant(tenant.id());
        let scope = CallerScope::new(&tenant, &who, NOTES_READ, UnitScope::Accessible);
        let marks = SearchQuery::parse("\u{301}\u{301}");
        assert!(crate::find::NoteFinder.find(&scope, &marks).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_khong_tim_thay() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("acme")
            .tenant("globex")
            .user_in("acme", "ada", 1, &[READ, WRITE, "notes.read_personal"])
            .user_in("globex", "gus", 2, &[READ, WRITE, "notes.read_personal"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = serde_json::json!({"title": "secret plan", "body": ""});
        let request = app.post("/api/v1/notes").token("ada").header("autoxide-tenant", "acme");
        assert_eq!(request.json(body).send().await.unwrap().status_code(), StatusCode::CREATED);
        for (who, tenant, expected) in [("ada", "acme", 1), ("gus", "globex", 0)] {
            let request = app.get("/api/v1/kernel/find?q=secret").token(who);
            let answer = request.header("autoxide-tenant", tenant).send().await.unwrap().json();
            assert_eq!(answer["data"]["groups"].as_array().unwrap().len(), expected, "{answer}");
        }
    })
    .await
    .unwrap();
}
