//! Danh sách ghi chú có `sort` và `q`, tool `update_note` kiểm phiên bản, tool `get_note_stats`, và cột `org_id` NOT
//! NULL. REST và MCP cho cùng kết quả (cùng service). Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use crate::tests::{app, mcp, rest};

/// Tạo ghi chú `title` của `ada`; trả ID.
async fn create(app: &TestApp, title: &str) -> String {
    let (status, made) = rest(app, "POST", "", "ada", Some(json!({"title": title}))).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["data"]["id"].as_str().unwrap().to_owned()
}

fn titles(page: &Value) -> Vec<&str> {
    page["data"].as_array().unwrap().iter().map(|n| n["title"].as_str().unwrap()).collect()
}

/// Đọc mọi trang của `query`, theo `next_cursor`, trả tiêu đề theo thứ tự.
async fn all_titles(app: &TestApp, query: &str) -> Vec<String> {
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut uri = format!("?limit=2&{query}");
        if let Some(cursor) = &cursor {
            uri.push_str(&format!("&cursor={cursor}"));
        }
        let (status, page) = rest(app, "GET", &uri, "ada", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        seen.extend(titles(&page).into_iter().map(str::to_owned));
        match page["pagination"]["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => return seen,
        }
    }
}

#[tokio::test]
async fn sap_xep_va_tim_theo_tieu_de() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Tiêu đề chữ thường, chữ đầu khác nhau: thứ tự A→Z giống nhau trên SQLite và Postgres (mọi collation).
        let mut ids = Vec::new();
        for title in ["banana", "apple", "cherry", "date"] {
            ids.push(create(&app, title).await);
        }
        // `apple` sửa sau cùng: đứng đầu khi sắp theo lúc sửa.
        let (status, _) =
            rest(&app, "PATCH", &format!("/{}", ids[1]), "ada", Some(json!({"body": "x"}))).await;
        assert_eq!(status, StatusCode::OK);

        // Mặc định: mới tạo trước.
        assert_eq!(all_titles(&app, "").await, ["date", "cherry", "apple", "banana"]);
        assert_eq!(
            all_titles(&app, "sort=created&order=asc").await,
            ["banana", "apple", "cherry", "date"]
        );
        // Tiêu đề: A→Z mặc định, `order=desc` đảo lại; phân trang qua con trỏ không lặp, không sót.
        assert_eq!(all_titles(&app, "sort=title").await, ["apple", "banana", "cherry", "date"]);
        assert_eq!(
            all_titles(&app, "sort=title&order=desc").await,
            ["date", "cherry", "banana", "apple"]
        );
        // Lúc sửa: sửa gần nhất trước.
        let updated = all_titles(&app, "sort=updated").await;
        assert_eq!(updated[0], "apple", "{updated:?}");
        assert_eq!(updated.len(), 4);

        // `q`: chứa chuỗi, không phân biệt hoa thường; kết hợp với `sort` và `count`.
        let (status, page) = rest(&app, "GET", "?q=AN&sort=title&count=true", "ada", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(titles(&page), ["banana"]);
        assert_eq!(page["pagination"]["total"], 1);
        let (_, page) = rest(&app, "GET", "?q=a&sort=title", "ada", None).await;
        assert_eq!(titles(&page), ["apple", "banana", "date"]);
        // `q` rỗng: không tìm.
        let (_, page) = rest(&app, "GET", "?q=%20&sort=title", "ada", None).await;
        assert_eq!(titles(&page), ["apple", "banana", "cherry", "date"]);

        // Con trỏ của cách sắp này không dùng được cho cách sắp khác: 422 trên `cursor`.
        let (_, first) = rest(&app, "GET", "?limit=1&sort=title", "ada", None).await;
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap();
        let (status, problem) =
            rest(&app, "GET", &format!("?sort=updated&cursor={cursor}"), "ada", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "cursor", "{problem}");
    })
    .await
    .unwrap();
}

/// Người dùng chỉ thấy ghi chú của mình cộng ghi chú được chia: trang theo `title` / `updated` chạy hai nhánh (của mình
/// / được chia) rồi gộp. Đọc hết mọi trang (trang nhỏ, cả hai chiều) phải ra đúng các ghi chú thấy được, đúng thứ tự
/// của danh sách cả khách, không lặp, không sót — kể cả ghi chú nằm ở CẢ HAI nhánh (của mình và cũng được chia cho
/// mình) và tiêu đề trùng giữa hai người (thứ tự do `id` quyết).
#[tokio::test]
async fn trang_hai_nhanh_theo_cot_sap_khong_lap_khong_sot() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let full = [("notes.read", Scope::Tenant), ("notes.write", Scope::Tenant)];
        let app = TestApp::builder(test)
            .member("ada", 0xada, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
            .member("carol", 0xca, root, &full)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let make = async |who: &str, title: &str| {
            let (status, made) = rest(&app, "POST", "", who, Some(json!({"title": title}))).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        let share = async |note: &str| {
            let body = json!({
                "object_kind": "notes.note", "object_id": note,
                "subject_kind": "user", "subject_id": uuid::Uuid::from_u128(0xada), "relation": "viewer",
            });
            let shared = app.post("/api/v1/kernel/shares").token("carol").json(body).send().await.unwrap();
            assert_eq!(shared.status_code().as_u16(), 201, "{}", shared.json());
        };
        let mut visible = Vec::new();
        // Tiêu đề chữ thường, khác nhau ở chữ đầu (cùng thứ tự trên mọi collation); một số trùng giữa hai người.
        for (index, title) in ["k", "c", "m", "a", "f", "q", "h"].iter().enumerate() {
            let note = make("ada", title).await;
            // Ghi chú của Ada cũng được chia cho Ada: nằm ở cả hai nhánh.
            if index % 2 == 0 {
                share(&note).await;
            }
            visible.push(note);
        }
        for (index, title) in ["b", "c", "d", "f", "j", "k", "n", "p", "r", "s"].iter().enumerate() {
            let note = make("carol", title).await;
            if index % 3 != 1 {
                share(&note).await;
                visible.push(note);
            }
        }
        // Sửa vài ghi chú: thứ tự theo lúc sửa khác thứ tự tạo.
        for note in [&visible[3], &visible[9], &visible[0]] {
            let (status, body) =
                rest(&app, "PATCH", &format!("/{note}"), "carol", Some(json!({"body": "x"}))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }

        for query in ["sort=title", "sort=title&order=desc", "sort=updated", "sort=updated&order=asc"] {
            // Kỳ vọng: danh sách cả khách (một câu, không tách) cùng cách sắp, giữ ghi chú Ada thấy được.
            let (status, all) = rest(&app, "GET", &format!("?limit=100&{query}"), "carol", None).await;
            assert_eq!(status, StatusCode::OK, "{all}");
            let expected: Vec<String> = all["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|note| note["id"].as_str().unwrap().to_owned())
                .filter(|id| visible.contains(id))
                .collect();
            assert_eq!(expected.len(), visible.len(), "{query}");
            for limit in [1, 2, 3, 5] {
                let mut seen = Vec::new();
                let mut cursor: Option<String> = None;
                loop {
                    let mut uri = format!("?limit={limit}&{query}");
                    if let Some(cursor) = &cursor {
                        uri.push_str(&format!("&cursor={cursor}"));
                    }
                    let (status, page) = rest(&app, "GET", &uri, "ada", None).await;
                    assert_eq!(status, StatusCode::OK, "{page}");
                    let data = page["data"].as_array().unwrap();
                    assert!(data.len() <= limit, "{query} {limit}: {page}");
                    seen.extend(data.iter().map(|note| note["id"].as_str().unwrap().to_owned()));
                    match page["pagination"]["next_cursor"].as_str() {
                        Some(next) => cursor = Some(next.to_owned()),
                        None => break,
                    }
                }
                assert_eq!(seen, expected, "{query} limit={limit}");
            }
            // `count=true` đếm mỗi ghi chú một lần.
            let (_, page) = rest(&app, "GET", &format!("?count=true&{query}"), "ada", None).await;
            assert_eq!(page["pagination"]["total"], visible.len(), "{page}");
        }
    })
    .await
    .unwrap();
}

/// `q` với chữ tiếng Việt: không phân biệt hoa thường và dấu, cùng kết quả trên SQLite và Postgres (trước đây SQLite
/// dùng `LOWER` chỉ hạ ASCII nên `ưu` không ra `Ưu đãi`). Ghi chú có từ trước `m0003_title_search` được bước dữ liệu
/// của nó điền `title_folded`.
#[tokio::test]
async fn tim_kiem_chu_co_dau_cung_ket_qua_hai_database() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for title in ["Ưu đãi tháng 12", "Đã giao hàng", "Sale"] {
            create(&app, title).await;
        }
        // Như dữ liệu trước migration: cột trống; lùi `m0003_title_search` rồi chạy lại, bước dữ liệu điền lại.
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write.sql("UPDATE notes_note SET title_folded = ''").execute().await.unwrap();
        write.commit().await.unwrap();
        let migrator = autoxide_kernel::unstable::migration::Migrator::new(vec![
            autoxide_kernel::migration::ModuleMigrations::new("notes", crate::migration::all()),
        ])
        .unwrap();
        let all = crate::migration::all();
        let at = all.iter().position(|step| step.name() == "m0003_title_search").unwrap();
        let steps = u32::try_from(all.len() - at).unwrap();
        migrator.down(app.database(), "notes", steps).await.unwrap();
        migrator.up(app.database()).await.unwrap();
        // `q` trong URL phải mã hoá phần trăm từng byte UTF-8.
        let found = async |q: &str| -> Vec<String> {
            let encoded: String = q.bytes().map(|byte| format!("%{byte:02X}")).collect();
            let (status, page) = rest(&app, "GET", &format!("?q={encoded}"), "ada", None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let mut found: Vec<String> = titles(&page).into_iter().map(str::to_owned).collect();
            found.sort();
            found
        };
        for q in ["Ưu", "ưu", "ƯU", "uu", "ưu ĐÃI", "THÁNG"] {
            assert_eq!(found(q).await, ["Ưu đãi tháng 12"], "q = {q}");
        }
        for q in ["Đã", "đã", "ĐÃ", "da"] {
            assert_eq!(found(q).await, ["Đã giao hàng", "Ưu đãi tháng 12"], "q = {q}");
        }
        assert!(found("ưu đã giao").await.is_empty());
        // Chỉ có dấu ghép: sau `fold` rỗng, như `q` trống (không lọc).
        assert_eq!(found("\u{301}").await.len(), 3);
    })
    .await
    .unwrap();
}

/// `%`, `_` trong `q` khớp đúng chính nó (không là ký tự đại diện của LIKE); `sort` hay `q` sai thì lỗi nói rõ.
#[tokio::test]
async fn tim_kiem_thoat_ky_tu_dai_dien_va_bao_loi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for title in ["50%_off", "500 offer", "plain"] {
            create(&app, title).await;
        }
        let (_, page) = rest(&app, "GET", "?q=%25", "ada", None).await;
        assert_eq!(titles(&page), ["50%_off"]);
        let (_, page) = rest(&app, "GET", "?q=_", "ada", None).await;
        assert_eq!(titles(&page), ["50%_off"]);
        let (_, page) = rest(&app, "GET", "?q=50", "ada", None).await;
        assert_eq!(titles(&page).len(), 2);

        let long = "a".repeat(201);
        let (status, problem) = rest(&app, "GET", &format!("?q={long}"), "ada", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "q", "{problem}");
        // Lỗi `q` và lỗi trang báo cùng một lần.
        let (status, problem) =
            rest(&app, "GET", &format!("?q={long}&order=up"), "ada", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        assert!(fields.contains(&"q") && fields.contains(&"order"), "{problem}");
        // Cột sắp lạ: không phải 200.
        let (status, problem) = rest(&app, "GET", "?sort=body", "ada", None).await;
        assert!(status.is_client_error(), "{status} {problem}");
        // Người khác không thấy ghi chú của Ada dù tìm đúng tiêu đề.
        let (_, page) = rest(&app, "GET", "?q=plain", "bob", None).await;
        assert!(titles(&page).is_empty(), "{page}");
    })
    .await
    .unwrap();
}

/// Tool `list_notes` nhận cùng `sort` / `q` / phân trang như REST và trả cùng kết quả.
#[tokio::test]
async fn tool_list_notes_co_sort_va_q_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for title in ["banana", "apple", "cherry"] {
            create(&app, title).await;
        }
        let ada = mcp(&app, "ada").await;
        let call = |input: Value| ada.call_tool(tool("notes.list_notes", input));
        let page = call(json!({"sort": "title", "limit": 2, "count": true})).await.unwrap();
        let page = page.structured_content.unwrap();
        assert_eq!(titles(&page), ["apple", "banana"]);
        assert_eq!(page["pagination"]["total"], 3);
        let cursor = page["pagination"]["next_cursor"].as_str().unwrap();
        let next = call(json!({"sort": "title", "limit": 2, "cursor": cursor})).await.unwrap();
        assert_eq!(titles(&next.structured_content.unwrap()), ["cherry"]);
        let found = call(json!({"q": "AN", "sort": "title"})).await.unwrap();
        assert_eq!(titles(&found.structured_content.unwrap()), ["banana"]);
        // Cột sắp lạ: lỗi 422 trên `sort`, như REST.
        let wrong = call(json!({"sort": "body"})).await.unwrap();
        assert_eq!(wrong.is_error, Some(true));
        let wrong = wrong.structured_content.unwrap();
        assert_eq!(wrong["errors"][0]["field"], "sort", "{wrong}");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Tool `update_note` kiểm phiên bản như `If-Match` của REST: bản cũ → 412 `precondition_failed` kèm bản hiện tại;
/// không gửi `version` hay gửi `*` thì ghi đè.
#[tokio::test]
async fn tool_update_note_kiem_phien_ban_nhu_if_match() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = create(&app, "Draft").await;
        let (_, read) = rest(&app, "GET", &format!("/{id}"), "ada", None).await;
        let old = read["data"]["version"].as_str().unwrap().to_owned();
        let ada = mcp(&app, "ada").await;
        let update = |input: Value| ada.call_tool(tool("notes.update_note", input));

        let first = update(json!({"id": id, "body": "from phone", "version": old})).await.unwrap();
        assert_eq!(first.is_error, Some(false), "{first:?}");
        let first = first.structured_content.unwrap();
        let current = first["data"]["version"].as_str().unwrap().to_owned();
        assert_ne!(current, old);

        // Bản cũ: lỗi `precondition_failed`, ghi chú không bị ghi đè.
        let stale = update(json!({"id": id, "body": "from laptop", "version": old})).await.unwrap();
        assert_eq!(stale.is_error, Some(true));
        let stale = stale.structured_content.unwrap();
        assert_eq!(stale["code"], "precondition_failed", "{stale}");
        // REST với `If-Match` cũ: cùng mã, cùng bản hiện tại (`current`); `ETag` của REST là `version` của MCP.
        let answer = app
            .request(Method::PATCH, &format!("/api/v1/notes/{id}"))
            .token("ada")
            .header("if-match", &format!("\"{old}\""))
            .json(json!({"body": "from laptop"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::PRECONDITION_FAILED);
        let problem = answer.json();
        assert_eq!(problem["code"], "precondition_failed");
        assert_eq!(problem["current"]["body"], "from phone", "{problem}");
        assert_eq!(stale["current"], problem["current"], "{stale}");
        assert_eq!(stale["version"], current.as_str(), "{stale}");
        let etag = answer.header("etag");
        assert_eq!(etag.trim_matches('"'), current.as_str());
        // `version` của ghi chú là `ETag` của REST.
        let (_, read) = rest(&app, "GET", &format!("/{id}"), "ada", None).await;
        assert_eq!(read["data"]["body"], "from phone");
        assert_eq!(read["data"]["version"], current.as_str());

        // Bản đúng và `*` ghi được; không có `version` thì ghi đè như trước.
        let ok = update(json!({"id": id, "body": "again", "version": current})).await.unwrap();
        assert_eq!(ok.is_error, Some(false));
        let any = update(json!({"id": id, "body": "forced", "version": "*"})).await.unwrap();
        assert_eq!(any.is_error, Some(false));
        let none = update(json!({"id": id, "body": "unchecked"})).await.unwrap();
        assert_eq!(none.is_error, Some(false));
        // Giá trị không phải phiên bản: không bao giờ khớp.
        let junk = update(json!({"id": id, "body": "x", "version": "abc"})).await.unwrap();
        assert_eq!(junk.structured_content.unwrap()["code"], "precondition_failed");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Tool `get_note_stats`: sau flag `notes.stats` như endpoint REST — tắt thì `feature_flag_off`, bật thì có số đếm.
#[tokio::test]
async fn tool_get_note_stats_sau_flag() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .member("ada", 0xada, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
            .member("boss", 0xb055, root, &[("kernel.flags.manage", Scope::Tenant)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (_, made) = rest(
            &app,
            "POST",
            "",
            "ada",
            Some(json!({"title": "Đi chợ", "body": "Sữa, trứng, bánh mì."})),
        )
        .await;
        let id = made["data"]["id"].as_str().unwrap();
        let ada = mcp(&app, "ada").await;
        let off = ada.call_tool(tool("notes.get_note_stats", json!({"id": id}))).await.unwrap();
        assert_eq!(off.is_error, Some(true));
        assert_eq!(off.structured_content.unwrap()["code"], "feature_flag_off");

        let on = app
            .request(Method::PUT, "/api/v1/kernel/flags/notes.stats/tenant")
            .token("boss")
            .json(json!({"enabled": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(on.status_code(), StatusCode::OK, "{}", on.text());
        let stats = ada.call_tool(tool("notes.get_note_stats", json!({"id": id}))).await.unwrap();
        assert_eq!(stats.is_error, Some(false));
        assert_eq!(
            stats.structured_content.unwrap()["data"],
            json!({"words": 6, "characters": 26})
        );
        // Ghi chú ngoài phạm vi: như không có.
        let other = uuid::Uuid::now_v7().to_string();
        let missing =
            ada.call_tool(tool("notes.get_note_stats", json!({"id": other}))).await.unwrap();
        assert_eq!(missing.structured_content.unwrap()["code"], "notes.note_not_found");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// `org_id` NOT NULL ở database (không chỉ ở kiểu Rust): dòng không có nút bị từ chối trên cả hai database.
#[tokio::test]
async fn org_id_khong_cho_null() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let tenant = app.default_tenant().id().as_uuid();
        let inserted = tx
            .sql(
                "INSERT INTO notes_note (tenant_id, id, owner_id, title, body, created_at, updated_at, org_id) \
                 VALUES (:tenant, :id, :owner, 'no unit', '', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, NULL)",
            )
            .bind("tenant", tenant)
            .bind("id", uuid::Uuid::now_v7())
            .bind("owner", uuid::Uuid::from_u128(1))
            .execute()
            .await;
        assert!(inserted.is_err(), "a note without a unit must be refused");
    })
    .await
    .unwrap();
}
