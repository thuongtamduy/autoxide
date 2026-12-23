//! Tách / gộp trên chương trình có mọi module (tiếp): con trỏ đồng bộ của thiết bị phải tải lại sau tách và gộp; tách
//! vào database điều khiển.

use super::*;

/// Luồng thay đổi ghi chú của khách `slug` sau con trỏ `cursor` (không con trỏ: từ đầu): trạng thái HTTP, `(id,
/// deleted)` của từng mục, và con trỏ của mục cuối.
async fn changes(
    app: &TestApp,
    slug: &str,
    cursor: Option<&str>,
) -> (u16, Vec<(Uuid, bool)>, Option<String>) {
    let path = match cursor {
        Some(cursor) => format!("/api/v1/notes/changes?cursor={cursor}"),
        None => "/api/v1/notes/changes".to_owned(),
    };
    let answer =
        app.get(&path).token("owner").header("autoxide-tenant", slug).send().await.unwrap();
    let status = answer.status_code().as_u16();
    let body = answer.json();
    if status != 200 {
        return (status, Vec::new(), body["code"].as_str().map(str::to_owned));
    }
    let data = body["data"].as_array().unwrap();
    let items = data
        .iter()
        .map(|item| {
            (item["id"].as_str().unwrap().parse().unwrap(), item["deleted"].as_bool().unwrap())
        })
        .collect();
    let last = data.last().map(|item| item["cursor"].as_str().unwrap().to_owned());
    (status, items, last)
}

/// Thiết bị đồng bộ ngoại tuyến đã có con trỏ không bị bỏ sót qua tách / gộp (dòng thay đổi chép sang giữ ID cũ hơn
/// con trỏ; bản ghi lâu không sửa thì không còn dòng nào): con trỏ cũ hơn lần tách / gộp nhận 410
/// `sync_cursor_expired` ở cả khách nguồn lẫn khách nhận — thiết bị tải lại từ đầu. Đọc lại không con trỏ thì bắt đầu
/// sau mốc, và con trỏ trả ra không cũ hơn mốc: thiết bị vừa tải lại không bị đẩy về tải lại lần nữa.
#[tokio::test]
async fn device_cursor_must_reload_after_split_and_merge() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let answer = app
            .post("/api/v1/organizations/unit-types")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(json!({"code": "store", "name": "Store"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let root = tenant(&app, "a").await.id().as_uuid();
        let north = unit(&app, root, "North").await;
        let shop = unit(&app, north, "North shop").await;
        for (org, title) in [(north, "North plan"), (shop, "Shop"), (root, "Head office plan")] {
            note(&app, org, title).await;
        }
        settle(&app).await;
        // Thiết bị đã đồng bộ tới lúc này: con trỏ sau mọi dòng thay đổi.
        let synced = Uuid::now_v7().to_string();
        assert_eq!(changes(&app, "a", Some(&synced)).await.0, 200);

        let split = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        quiet(&app, &["a"]).await;
        let started = service.start(Actor::system(), &split, None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        settle(&app).await;
        let expired = (410, Vec::new(), Some("sync_cursor_expired".to_owned()));
        assert_eq!(changes(&app, "a", Some(&synced)).await, expired, "split: the source");
        // Khách mới cũng có mốc (người dùng đi theo nhánh mang con trỏ của luồng cũ); `owner` không đọc được khách đó.
        let moved = tenant(&app, "a-north").await;
        assert_eq!(count(moved.database(), "notes_changes", ("record_id", started.id)).await, 1);
        let source = tenant(&app, "a").await;
        assert_eq!(count(source.database(), "notes_changes", ("record_id", started.id)).await, 1);

        // Tải lại: đọc không con trỏ bắt đầu sau mốc (danh sách vừa tải đã có mọi thứ trước đó); ghi chú mới hiện ra,
        // và con trỏ của nó dùng tiếp được, không bị 410 nữa.
        let (status, items, _) = changes(&app, "a", None).await;
        assert_eq!((status, items), (200, Vec::new()));
        note(&app, root, "After the split").await;
        let (status, items, cursor) = changes(&app, "a", None).await;
        assert_eq!((status, items.len()), (200, 1), "{items:?}");
        let (status, _, _) = changes(&app, "a", cursor.as_deref()).await;
        assert_eq!(status, 200);
        // Bước dọn chạy lại (lượt bị ngắt sau khi commit): không ghi mốc thứ hai, con trỏ của thiết bị vừa tải lại vẫn
        // dùng được (không bị 410 oan).
        let again = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("state"), "switched")
            .and_where(Expr::col(Alias::new("id")).eq(started.id))
            .to_owned();
        source.database().write().execute(&again).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        settle(&app).await;
        assert_eq!(count(source.database(), "notes_changes", ("record_id", started.id)).await, 1);
        assert_eq!(changes(&app, "a", cursor.as_deref()).await.0, 200);

        // Gộp nhánh về: con trỏ của khách nhận lấy trước lần gộp cũng phải tải lại.
        let synced = Uuid::now_v7().to_string();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "The north branch comes back.".to_owned(),
        )
        .into(Some("a".to_owned()))
        .under_org(Some(root));
        quiet(&app, &["a-north", "a"]).await;
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        settle(&app).await;
        assert_eq!(changes(&app, "a", Some(&synced)).await, expired, "merge: the receiving tenant");
        let (status, _, _) = changes(&app, "a", None).await;
        assert_eq!(status, 200);
    })
    .await
    .unwrap();
}

/// Tạo nút `name` dưới `parent` ở khách `slug`.
async fn unit_in(app: &TestApp, slug: &str, parent: Uuid, name: &str) -> Uuid {
    let body = json!({"parent_id": parent, "unit_type": "store", "name": name});
    let answer = app
        .post("/api/v1/organizations/units")
        .token("owner")
        .header("autoxide-tenant", slug)
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 201, "{}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap().parse().unwrap()
}

/// Tách vào database điều khiển (placement `main`): khách con `c` (database riêng) tách nhánh `north` thành khách gốc
/// mới ở `main`. Bước `switch` giữ transaction ghi của `main`; trước đây nó còn đọc nút của nhánh qua pool ghi của
/// database đích — chính `main` — nên trên SQLite (pool ghi một kết nối) lượt tách treo tới hết giờ chờ kết nối.
#[tokio::test]
async fn split_into_the_control_database() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .child_tenant("c", "a", true)
            .principal_in("c", "owner", Principal::with_all_permissions(Uuid::from_u128(2)));
        builder = with_modules(builder);
        let app = builder.build().await.unwrap();
        app.skip_relocation_wait().unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let (a, c) = (tenant(&app, "a").await, tenant(&app, "c").await);
        assert_ne!(a.placement(), c.placement(), "the child has its own database");
        let main = a.database().clone();
        let answer = app
            .post("/api/v1/organizations/unit-types")
            .token("owner")
            .header("autoxide-tenant", "c")
            .json(json!({"code": "store", "name": "Store"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let child = c.id().as_uuid();
        let north = unit_in(&app, "c", child, "North").await;
        let shop = unit_in(&app, "c", north, "North shop").await;
        set_time_zone(&app, "c", north, "Asia/Ho_Chi_Minh").await;
        set_time_zone(&app, "c", shop, "Asia/Bangkok").await;
        settle(&app).await;

        let split = RelocationInput::new(
            RelocationKind::Split,
            "c".to_owned(),
            "The north branch becomes its own company on the main database.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("c-north".to_owned()))
        .name(Some("C North".to_owned()))
        .placement(Some("main".to_owned()))
        .keep_parent(false);
        quiet(&app, &["c"]).await;
        let started = service.start(Actor::system(), &split, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        settle(&app).await;
        let moved = tenant(&app, "c-north").await;
        assert_eq!(moved.id().as_uuid(), north);
        assert_eq!(moved.placement(), a.placement(), "the new tenant is on the control database");
        // Hai nút của nhánh và cài đặt của chúng đi theo sang `main`.
        assert_eq!(count(&main, "organizations_unit", ("tenant_id", north)).await, 2);
        assert_eq!(count(&main, SETTINGS, ("tenant_id", north)).await, 2);
        checks_pass(&app).await;
    })
    .await
    .unwrap();
}
