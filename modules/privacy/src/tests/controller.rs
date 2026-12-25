//! Hồ sơ pháp nhân của khách: khai / sửa / đọc, `If-Match`, quyền, cách ly giữa khách, điền sẵn vào hồ sơ theo luật,
//! bản đã lập giữ nguyên bản chụp.

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use super::{ALL, app, events, rest};

/// "Tôi thấy chưa có hồ sơ" ở tham số `if_match` của [`put`]: gửi `If-None-Match: *` thay `If-Match`.
const NONE_YET: &str = "none yet";

/// `PUT /controller` với `If-Match` tuỳ chọn (hay [`NONE_YET`]); trả trạng thái, `ETag` (rỗng khi không có) và thân.
async fn put(
    app: &TestApp,
    who: &str,
    if_match: Option<&str>,
    body: Value,
) -> (StatusCode, String, Value) {
    let mut request =
        app.request(Method::from_name("PUT").unwrap(), "/api/v1/privacy/controller").token(who);
    if let Some(seen) = if_match {
        let header = if seen == NONE_YET { "if-none-match" } else { "if-match" };
        request = request.header(header, if seen == NONE_YET { "*" } else { seen });
    }
    let answer = request.json(body).send().await.unwrap();
    (answer.status_code(), answer.header("etag").to_owned(), answer.json())
}

async fn get(app: &TestApp, who: &str) -> (StatusCode, String, Value) {
    let answer = app
        .request(Method::from_name("GET").unwrap(), "/api/v1/privacy/controller")
        .token(who)
        .send()
        .await
        .unwrap();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), answer.header("etag").to_owned(), json)
}

fn profile() -> Value {
    json!({
        "name": "Công ty TNHH Mẫu",
        "tax_code": "0101234567",
        "address": "1 Đường Mẫu, Hà Nội",
        "representative": "Nguyễn Văn A",
        "contact": "contact@example.com",
        "protection_unit": "Bộ phận bảo vệ dữ liệu cá nhân",
        "protection_contact": "dpo@example.com",
    })
}

/// Mọi trường bắt buộc của loại `kind`, điền giá trị mẫu (trừ những trường `skip`).
async fn complete_content(app: &TestApp, kind: &str) -> Value {
    let (_, rules) = rest(app, "GET", "/rules", "dpo", None).await;
    let fields = rules["data"][0]["dossiers"][kind]["fields"].as_array().unwrap().clone();
    let mut content = serde_json::Map::new();
    for field in fields.iter().filter(|field| field["required"] == true) {
        let key = field["key"].as_str().unwrap().to_owned();
        let value =
            if field["list"] == true { json!(["Mục mẫu"]) } else { json!("Nội dung mẫu") };
        content.insert(key, value);
    }
    Value::Object(content)
}

#[tokio::test]
async fn khai_sua_doc_voi_if_match() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Chưa khai: 404 có mã riêng; đòi phiên bản của thứ chưa có là 412.
        let (status, _, problem) = get(&app, "dpo").await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("privacy.controller_not_set"))
        );
        let (status, _, problem) = put(&app, "dpo", Some("\"1\""), profile()).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::PRECONDITION_FAILED, Some("precondition_failed")),
            "{problem}"
        );

        // Khai lần đầu, nói rõ "tôi thấy chưa có"; chỉ `name` bắt buộc.
        let (status, first, created) = put(&app, "dpo", Some(NONE_YET), profile()).await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert!(!first.is_empty());
        assert_eq!(created["data"]["tax_code"], "0101234567");
        let (status, read, got) = get(&app, "dpo").await;
        assert_eq!((status, read.as_str()), (StatusCode::OK, first.as_str()));
        assert_eq!(got["data"], created["data"]);

        // Gửi lại đúng giá trị: không đổi phiên bản, không thêm event.
        let (status, same, _) = put(&app, "dpo", Some(&first), profile()).await;
        assert_eq!((status, same.as_str()), (StatusCode::OK, first.as_str()));

        // Sửa với phiên bản đúng; thay toàn bộ nên trường bỏ trống bị xoá.
        let (status, second, changed) =
            put(&app, "dpo", Some(&first), json!({"name": "Công ty Mới"})).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_ne!(second, first);
        assert_eq!(changed["data"]["name"], "Công ty Mới");
        assert_eq!(changed["data"]["tax_code"], "");

        // Phiên bản cũ: 412 kèm bản hiện tại.
        let (status, _, problem) = put(&app, "dpo", Some(&first), profile()).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(problem["current"]["name"], "Công ty Mới", "{problem}");

        // Đã có hồ sơ mà nói "tôi thấy chưa có": 412 kèm bản hiện tại, không ghi đè.
        let (status, _, problem) = put(&app, "dpo", Some(NONE_YET), profile()).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(problem["current"]["name"], "Công ty Mới", "{problem}");

        // Người ghi được mà không đọc được: 412 không mang bản hiện tại.
        let (status, etag, problem) = put(&app, "writer", Some(NONE_YET), profile()).await;
        assert_eq!((status, etag.as_str()), (StatusCode::PRECONDITION_FAILED, ""), "{problem}");
        assert!(problem.get("current").is_none_or(Value::is_null), "{problem}");

        // Lỗi dữ liệu: gom một lần (tên rỗng, mã số quá dài).
        let bad = json!({"name": "  ", "tax_code": "x".repeat(51)});
        let (status, _, problem) = put(&app, "dpo", None, bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");

        let names = events(app.database()).await;
        let count = names.iter().filter(|name| *name == "privacy.controller_updated").count();
        assert_eq!(count, 2, "{names:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_ho_so_phap_nhan_o_nut_goc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        put(&app, "dpo", None, profile()).await;
        for (who, code) in [("ada", "permission_denied"), ("branch", "org_out_of_scope")] {
            let (status, _, problem) = get(&app, who).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)));
            let (status, _, problem) = put(&app, who, None, profile()).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)));
        }
        // Chỉ đọc được thì không sửa được.
        let app = TestApp::builder(test)
            .user("reader", 0x7ead, &["privacy.dossiers.read"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        assert_eq!(get(&app, "reader").await.0, StatusCode::OK);
        let (status, _, problem) = put(&app, "reader", None, profile()).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ho_so_phap_nhan_cach_ly_giua_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant_dedicated("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, _, _) = put(&app, "dpo-one", None, profile()).await;
        assert_eq!(status, StatusCode::OK);
        // Khách kia không thấy, và khai riêng của mình không đụng bản của khách một.
        assert_eq!(get(&app, "dpo-two").await.0, StatusCode::NOT_FOUND);
        let (status, _, _) = put(&app, "dpo-two", None, json!({"name": "Khách Hai"})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, one) = get(&app, "dpo-one").await;
        let (_, _, two) = get(&app, "dpo-two").await;
        assert_eq!(one["data"]["name"], "Công ty TNHH Mẫu");
        assert_eq!(two["data"]["name"], "Khách Hai");
        // Hồ sơ điền sẵn của khách hai không mang dòng của khách một.
        let body = json!({"kind": "processing_impact", "title": "Hai", "prefill": true});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo-two", Some(body)).await;
        let parties = created["data"]["content"]["parties"].to_string();
        assert!(parties.contains("Khách Hai") && !parties.contains("Mẫu"), "{parties}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dien_san_lay_ben_kiem_soat_tu_ho_so_phap_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Chưa khai hồ sơ pháp nhân: điền sẵn không có dòng bên kiểm soát (và không lỗi).
        let body = json!({"kind": "processing_impact", "title": "Trước", "prefill": true});
        let (status, before) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{before}");
        assert!(before["data"]["content"].get("parties").is_none(), "{before}");
        assert!(before["data"]["content"].get("protection_contacts").is_none());

        put(&app, "dpo", None, profile()).await;
        let body = json!({"kind": "processing_impact", "title": "Sau", "prefill": true});
        let (_, impact) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let content = &impact["data"]["content"];
        let line = content["parties"][0].as_str().unwrap();
        for part in ["Công ty TNHH Mẫu", "0101234567", "1 Đường Mẫu, Hà Nội", "Nguyễn Văn A"] {
            assert!(line.contains(part), "{line}");
        }
        assert_eq!(
            content["protection_contacts"],
            "Bộ phận bảo vệ dữ liệu cá nhân — dpo@example.com"
        );
        let body = json!({"kind": "transfer_impact", "title": "Ra nước ngoài", "prefill": true});
        let (_, transfer) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let line = transfer["data"]["content"]["parties"][0].as_str().unwrap();
        assert!(line.starts_with("Công ty TNHH Mẫu — controller"), "{line}");
        // Không `prefill`: không đọc hồ sơ pháp nhân; nội dung người gọi gửi thắng điền sẵn.
        let body = json!({"kind": "processing_impact", "title": "Tay", "content": {"parties": ["Tự gõ"]}, "prefill": true});
        let (_, manual) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        assert_eq!(manual["data"]["content"]["parties"], json!(["Tự gõ"]));
        let body = json!({"kind": "processing_impact", "title": "Không điền"});
        let (_, plain) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        assert!(plain["data"]["content"].get("parties").is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_da_lap_giu_nguyen_khi_ho_so_phap_nhan_doi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, etag, _) = put(&app, "dpo", None, profile()).await;
        let body = json!({"kind": "processing_impact", "title": "Hồ sơ", "prefill": true});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let fill = json!({"content": complete_content(&app, "processing_impact").await});
        // Giữ dòng đã điền sẵn: chỉ bổ sung các trường còn thiếu.
        let mut fill = fill;
        for key in ["parties", "protection_contacts"] {
            fill["content"].as_object_mut().unwrap().remove(key);
        }
        rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(fill)).await;
        let (status, finalized) =
            rest(&app, "POST", &format!("/dossiers/{id}/finalize"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK, "{finalized}");
        let frozen = finalized["data"]["content"].clone();
        assert!(frozen["parties"][0].as_str().unwrap().contains("Công ty TNHH Mẫu"));

        // Đổi hồ sơ pháp nhân: bản đã lập không đổi; bản mới điền sẵn theo hồ sơ mới.
        let (status, _, _) =
            put(&app, "dpo", Some(&etag), json!({"name": "Tên Mới", "tax_code": "999"})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, after) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        assert_eq!(after["data"]["content"], frozen);
        assert_eq!(after["data"]["updated_at"], finalized["data"]["updated_at"]);
        let (_, revised) =
            rest(&app, "POST", &format!("/dossiers/{id}/revisions"), "dpo", None).await;
        assert_eq!(
            revised["data"]["content"], frozen,
            "phiên bản mới chép bản cũ, không đọc lại hồ sơ pháp nhân"
        );
        let body = json!({"kind": "processing_impact", "title": "Mới", "prefill": true});
        let (_, fresh) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        assert!(fresh["data"]["content"]["parties"][0].as_str().unwrap().contains("Tên Mới"));
    })
    .await
    .unwrap();
}

/// Nhiều người cùng sửa với cùng một phiên bản: đúng một người thắng; nhiều người cùng khai lần đầu: không ai hỏng
/// dữ liệu và chỉ còn một dòng.
#[tokio::test]
async fn ghi_dong_thoi_ho_so_phap_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let race = |etag: Option<&str>, tag: &str| {
            let body = json!({"name": format!("Bên {tag}")});
            let app = &app;
            let etag = etag.map(str::to_owned);
            async move { put(app, "dpo", etag.as_deref(), body).await }
        };
        // Cùng nói "tôi thấy chưa có hồ sơ": đúng một người khai được, người khác nhận 412 kèm bản vừa khai.
        let (a, b, c, d) = tokio::join!(
            race(Some(NONE_YET), "a"),
            race(Some(NONE_YET), "b"),
            race(Some(NONE_YET), "c"),
            race(Some(NONE_YET), "d")
        );
        let (won, lost): (Vec<_>, Vec<_>) =
            [a, b, c, d].into_iter().partition(|(status, _, _)| *status == StatusCode::OK);
        assert_eq!((won.len(), lost.len()), (1, 3), "{won:?} {lost:?}");
        for (status, _, body) in &lost {
            assert_eq!(*status, StatusCode::PRECONDITION_FAILED, "{body}");
            assert_eq!(body["current"]["name"], won[0].2["data"]["name"], "{body}");
        }
        // Không nêu điều kiện: ai cũng ghi được, lần lượt.
        let (a, b) = tokio::join!(race(None, "x"), race(None, "y"));
        assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK), "{a:?} {b:?}");
        let (_, version, _) = get(&app, "dpo").await;
        let rows: Vec<(i64,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT COUNT(*) FROM privacy_controller")
                .all()
                .await
                .unwrap()
        };
        assert_eq!(rows[0].0, 1);

        // Cùng một phiên bản: đúng một người thắng.
        let (a, b, c, d) = tokio::join!(
            race(Some(&version), "e"),
            race(Some(&version), "f"),
            race(Some(&version), "g"),
            race(Some(&version), "h")
        );
        let won = [a, b, c, d].iter().filter(|(status, _, _)| *status == StatusCode::OK).count();
        assert_eq!(won, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_ho_so_phap_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let dpo = app.mcp("dpo").await.unwrap();
        let missing =
            dpo.call_tool(tool("privacy.get_controller_profile", json!({}))).await.unwrap();
        assert_eq!(missing.is_error, Some(true), "{missing:?}");
        let set = dpo.call_tool(tool("privacy.set_controller_profile", profile())).await.unwrap();
        assert_ne!(set.is_error, Some(true), "{set:?}");
        let read = dpo.call_tool(tool("privacy.get_controller_profile", json!({}))).await.unwrap();
        assert_eq!(read.structured_content.unwrap()["data"]["name"], "Công ty TNHH Mẫu");
        // Cùng kết quả với REST.
        let (_, _, rest_read) = get(&app, "dpo").await;
        assert_eq!(rest_read["data"]["representative"], "Nguyễn Văn A");
        // Người không có quyền không gọi được tool (không thấy hay bị từ chối).
        let ada = app.mcp("ada").await.unwrap();
        let denied = ada.call_tool(tool("privacy.get_controller_profile", json!({}))).await;
        assert!(denied.is_err() || denied.unwrap().is_error == Some(true));
    })
    .await
    .unwrap();
}
