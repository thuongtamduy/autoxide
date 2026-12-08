//! Độ sâu `own` trên khu dùng chung, mẫu trang, hộp việc duyệt, chuyển hướng dời nút, nhả khoá sửa: dữ liệu có chủ chỉ
//! thấy / sửa của chính mình (danh sách và từng bản ghi khớp nhau), mẫu cài sẵn dùng chung, dòng mất người tạo là của
//! không ai. Chạy trên SQLite và Postgres.

use super::own_branch::{Tree, create_as, etag_as, own_app, write_as};
use super::*;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

fn layout() -> Value {
    json!({"type": "layout", "schema": 1, "sections": [
        {"id": "h", "block": "content.heading", "props": {"text": "Xin chào"}}
    ]})
}

/// Tạo khu dùng chung `name` ở nút `org` bằng `who`; trả (status, ID nếu tạo được).
async fn section(app: &TestApp, who: &str, name: &str, org: OrgId) -> (StatusCode, Option<String>) {
    let body = json!({"name": name, "org_id": org.as_uuid(), "layout": layout()});
    let made = send(app, "POST", "/shared-sections", Some(who), &[], Some(body)).await;
    let id = made.json()["data"]["id"].as_str().map(str::to_owned);
    (made.status_code(), id)
}

/// Lưu một trang bố cục của `who` ở nút `org` thành mẫu `name`; trả ID mẫu.
async fn template(app: &TestApp, who: &str, name: &str, org: OrgId) -> String {
    let page = create_as(app, who, "page", name, org).await;
    let tag = etag_as(app, who, &page).await;
    let body = json!({"layout": layout()});
    let saved = send(
        app,
        "PUT",
        &format!("/entries/{page}/layout"),
        Some(who),
        &[("if-match", &tag)],
        Some(body),
    )
    .await;
    assert_eq!(saved.status_code(), StatusCode::OK, "{}", saved.json());
    let body = json!({"entry_id": page, "name": name, "industry": "other"});
    let made = send(app, "POST", "/page-templates", Some(who), &[], Some(body)).await;
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
    made.json()["data"]["id"].as_str().unwrap().to_owned()
}

/// ID trong trang danh sách `uri` mà `who` thấy.
async fn listed(app: &TestApp, who: &str, uri: &str) -> Vec<String> {
    let answer = send(app, "GET", uri, Some(who), &[], None).await;
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    answer.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Tạo trang từ mẫu `template` bằng `who`; trả status và mã lỗi.
async fn from_template(
    app: &TestApp,
    who: &str,
    template: &str,
    org: OrgId,
) -> (StatusCode, Value) {
    let body = json!({"template_id": template, "title": "Trang mới", "org_id": org.as_uuid()});
    let made = send(app, "POST", "/entries/from-template", Some(who), &[], Some(body)).await;
    (made.status_code(), made.json())
}

async fn orphan(app: &TestApp, table: &str, id: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .sql(&format!("UPDATE {table} SET created_by = NULL WHERE id = :id"))
        .bind("id", Uuid::parse_str(id).unwrap())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Khu dùng chung: người `own` tạo được trong nhánh của grant (cả nút con A1), không ở nhánh B; danh sách và mở theo ID
/// chỉ thấy khu của chính mình — không thấy của `own2` cùng nút, không thấy khu mất người tạo.
#[tokio::test]
async fn khu_dung_chung_theo_chu_o_do_sau_own() {
    TestDatabase::run(async |test| {
        let (app, Tree { a, b, a1 }) = own_app(test).await;
        let (status, mine) = section(&app, "own", "Của tôi ở A1", a1).await;
        assert_eq!(status, StatusCode::CREATED, "tạo ở nút con trong nhánh");
        let mine = mine.unwrap();
        let (status, _) = section(&app, "own", "Ở B", b).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (_, theirs) = section(&app, "own2", "Của own2 ở A", a).await;
        let theirs = theirs.unwrap();
        let (_, lost) = section(&app, "own", "Sẽ mất người tạo", a).await;
        let lost = lost.unwrap();
        orphan(&app, "content_shared_sections", &lost).await;

        assert_eq!(
            listed(&app, "own", "/shared-sections?limit=50").await,
            std::slice::from_ref(&mine)
        );
        for (id, expected) in [
            (&mine, StatusCode::OK),
            (&theirs, StatusCode::NOT_FOUND),
            (&lost, StatusCode::NOT_FOUND),
        ] {
            let answer =
                send(&app, "GET", &format!("/shared-sections/{id}"), Some("own"), &[], None).await;
            assert_eq!(answer.status_code(), expected, "{id}: {}", answer.json());
        }
    })
    .await
    .unwrap();
}

/// Mẫu trang: như khu dùng chung — tạo trong nhánh của grant, danh sách và dùng mẫu chỉ với mẫu của chính mình. Mẫu cài
/// sẵn (`preset_key`, không có người tạo) không xét chủ nhưng vẫn xét nút: mẫu cài sẵn ở nút A hiện và dùng được với
/// `own` ở A; ở nút B (ngoài phạm vi) thì không hiện, dựng trang từ nó → 404.
#[tokio::test]
async fn mau_trang_theo_chu_va_mau_cai_san_dung_chung() {
    TestDatabase::run(async |test| {
        let (app, Tree { a, b, a1 }) = own_app(test).await;
        let mine = template(&app, "own", "Mẫu của tôi", a1).await;
        let theirs = template(&app, "own2", "Mẫu của own2", a).await;
        let lost = template(&app, "own", "Mẫu sẽ mất người tạo", a).await;
        orphan(&app, "content_page_templates", &lost).await;
        let installed =
            send(&app, "POST", "/page-templates/presets", Some("boss"), &[], None).await;
        assert!(installed.status_code().is_success(), "{}", installed.json());
        let presets: Vec<String> = installed.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect();
        assert!(presets.len() >= 2);
        let (at_a, at_b) = (&presets[0], &presets[1]);
        for (id, org) in [(at_a, a), (at_b, b)] {
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            write
                .sql("UPDATE content_page_templates SET org_id = :org WHERE id = :id")
                .bind("org", org.as_uuid())
                .bind("id", Uuid::parse_str(id).unwrap())
                .execute()
                .await
                .unwrap();
            write.commit().await.unwrap();
        }

        let seen = listed(&app, "own", "/page-templates?limit=200").await;
        assert!(seen.contains(&mine) && seen.contains(at_a), "{seen:?}");
        assert!(
            !seen.contains(&theirs) && !seen.contains(&lost) && !seen.contains(at_b),
            "{seen:?}"
        );
        for id in [&theirs, &lost, at_b] {
            let (status, answer) = from_template(&app, "own", id, a).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
            assert_eq!(answer["code"], "content.page_template_not_found");
        }
        for id in [&mine, at_a] {
            let (status, answer) = from_template(&app, "own", id, a).await;
            assert_eq!(status, StatusCode::CREATED, "{answer}");
        }
    })
    .await
    .unwrap();
}

/// Hộp việc duyệt với `content.publish` độ sâu `own`: chỉ mục chờ duyệt của chính mình, không thấy tiêu đề bản nháp
/// của người khác cùng nút.
#[tokio::test]
async fn hop_viec_duyet_theo_chu() {
    TestDatabase::run(async |test| {
        let (app, Tree { a, .. }) = own_app(test).await;
        let mut waiting = Vec::new();
        for who in ["own", "own2"] {
            let id = create_as(&app, who, "post", &format!("Chờ duyệt của {who}"), a).await;
            let uri = format!("/entries/{id}/request-review");
            let (status, code) = write_as(&app, who, "POST", &uri, &id, None).await;
            assert_eq!(status, StatusCode::OK, "{code:?}");
            waiting.push(id);
        }
        let inbox = app
            .get(&format!("/api/v1/kernel/work?org_id={}", a.as_uuid()))
            .token("own")
            .send()
            .await
            .unwrap()
            .json();
        let records: Vec<&str> = inbox["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["target"]["record_id"].as_str())
            .collect();
        assert_eq!(records, [waiting[0].as_str()], "{inbox}");
    })
    .await
    .unwrap();
}

/// Dời chuyển hướng giữa hai nút, một nút đang khoá: B (khoá) → A (mở) và A (mở) → B (khoá) đều 403 `org_frozen` —
/// đổi chuyển hướng là ghi ở cả nút cũ lẫn nút mới.
#[tokio::test]
async fn doi_nut_chuyen_huong_kiem_ca_nut_cu_va_moi() {
    TestDatabase::run(async |test| {
        let (app, Tree { a, b, .. }) = own_app(test).await;
        let body = |org: OrgId, from: &str| {
            json!({"org_id": org.as_uuid(), "from_path": from, "to_url": "https://example.com/", "status_code": 301})
        };
        let mut made = Vec::new();
        for (org, from) in [(a, "/o-a"), (b, "/o-b")] {
            let answer = send(&app, "POST", "/redirects", Some("boss"), &[], Some(body(org, from))).await;
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
            made.push(answer.json()["data"]["id"].as_str().unwrap().to_owned());
        }
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, b, false).await.unwrap();
        write.commit().await.unwrap();
        for (id, to) in [(&made[0], body(b, "/o-a")), (&made[1], body(a, "/o-b"))] {
            let answer =
                send(&app, "PATCH", &format!("/redirects/{id}"), Some("boss"), &[("if-match", "*")], Some(to))
                    .await;
            assert_eq!(
                (answer.status_code(), answer.json()["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{id}"
            );
        }
    })
    .await
    .unwrap();
}

/// Nhả khoá sửa trên mục người gọi không thấy: 404 như ID không có (không lộ mục tồn tại).
#[tokio::test]
async fn nha_khoa_sua_muc_khong_thay_la_404() {
    TestDatabase::run(async |test| {
        let (app, Tree { a, .. }) = own_app(test).await;
        let theirs = create_as(&app, "mixed", "post", "Của người khác", a).await;
        let made_up = Uuid::now_v7().to_string();
        for id in [theirs, made_up] {
            let answer = send(
                &app,
                "DELETE",
                &format!("/entries/{id}/edit-lock"),
                Some("writer-own"),
                &[],
                None,
            )
            .await;
            assert_eq!(
                (answer.status_code(), answer.json()["code"].as_str()),
                (StatusCode::NOT_FOUND, Some("content.not_found")),
                "{id}"
            );
        }
    })
    .await
    .unwrap();
}
