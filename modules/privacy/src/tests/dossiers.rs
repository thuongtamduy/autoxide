//! Hồ sơ theo luật: nháp → đã lập → đã nộp, phiên bản mới, xuất, điền sẵn, quyền, cách ly giữa khách, MCP.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Map, Value, json};

use super::{ALL, app, events, purpose, rest};

/// Mọi trường bắt buộc của loại `kind` theo bộ quy định đang hiệu lực, điền giá trị mẫu.
pub(super) async fn complete_content(app: &TestApp, kind: &str) -> Value {
    let (_, rules) = rest(app, "GET", "/rules", "dpo", None).await;
    let fields = rules["data"][0]["dossiers"][kind]["fields"].as_array().unwrap().clone();
    let mut content = Map::new();
    for field in fields.iter().filter(|field| field["required"] == true) {
        let key = field["key"].as_str().unwrap().to_owned();
        let value =
            if field["list"] == true { json!(["Mục mẫu"]) } else { json!("Nội dung mẫu") };
        content.insert(key, value);
    }
    Value::Object(content)
}

#[tokio::test]
async fn ho_so_nhap_lap_nop_va_phien_ban_moi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        purpose(&app, "marketing.email").await;
        let body =
            json!({"kind": "processing_impact", "title": "Toàn bộ hoạt động", "prefill": true});
        let (status, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let draft = created["data"].clone();
        let id = draft["id"].as_str().unwrap().to_owned();
        assert_eq!((draft["status"].as_str(), draft["version"].as_i64()), (Some("draft"), Some(1)));
        assert_eq!(draft["series_id"], draft["id"]);
        // Điền sẵn từ mục đích đã khai (bảng của chính module) và loại dữ liệu trong thông báo.
        assert!(
            draft["content"]["purposes"][0].as_str().unwrap().contains("marketing.email"),
            "{draft}"
        );
        assert_eq!(draft["content"]["data_kinds"], json!(["email"]));

        // Khoá lạ, sai kiểu: báo mọi lỗi một lần.
        let bad =
            json!({"content": {"nope": "x", "purposes": "not a list", "consent": ["not a text"]}});
        let (status, problem) =
            rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"].as_array().unwrap().len(), 3, "{problem}");
        let bad = json!({"kind": "diary", "title": ""});
        let (status, problem) = rest(&app, "POST", "/dossiers", "dpo", Some(bad)).await;
        assert_eq!(
            (status, problem["errors"].as_array().map(Vec::len)),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(2))
        );

        // Lập khi thiếu trường bắt buộc: một lỗi cho mỗi trường thiếu.
        let (status, problem) =
            rest(&app, "POST", &format!("/dossiers/{id}/finalize"), "dpo", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            problem["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|error| error["field"] == "content.risk_assessment")
        );
        let (_, exported) = rest(&app, "GET", &format!("/dossiers/{id}/export"), "dpo", None).await;
        assert!(exported["data"]["missing"].as_array().unwrap().len() > 5);

        let fill = json!({"content": complete_content(&app, "processing_impact").await});
        let (status, _) = rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(fill)).await;
        assert_eq!(status, StatusCode::OK);
        // `null` bỏ một trường; điền lại.
        let drop = json!({"content": {"consent": null}});
        let (_, dropped) = rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(drop)).await;
        assert!(dropped["data"]["content"].get("consent").is_none());
        let again = json!({"content": {"consent": "Xin đồng ý qua biểu mẫu đăng ký."}});
        rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(again)).await;

        let (status, finalized) =
            rest(&app, "POST", &format!("/dossiers/{id}/finalize"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK, "{finalized}");
        assert_eq!(finalized["data"]["status"], "final");
        assert!(finalized["data"]["finalized_at"].is_string());
        let (status, problem) =
            rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(json!({"title": "x"})))
                .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.dossier_not_draft"))
        );

        // Ghi đã nộp: không lùi trước lúc lập, không ghi đè.
        let uri = format!("/dossiers/{id}/submission");
        // Ngày nộp trước lúc lập và số tiếp nhận quá dài: báo cùng một lần.
        let early = json!({
            "submitted_at": Timestamp::now() - Duration::from_days(2),
            "reference": "x".repeat(201),
        });
        let (status, problem) = rest(&app, "POST", &uri, "dpo", Some(early)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");
        let (status, submitted) =
            rest(&app, "POST", &uri, "dpo", Some(json!({"reference": "A05-123"}))).await;
        assert_eq!(status, StatusCode::OK, "{submitted}");
        assert_eq!(submitted["data"]["status"], "submitted");
        assert_eq!(submitted["data"]["submission_reference"], "A05-123");
        let (status, problem) = rest(&app, "POST", &uri, "dpo", Some(json!({}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.dossier_already_submitted"))
        );

        // Cập nhật = phiên bản mới; chỉ một bản nháp mỗi hồ sơ.
        let (status, revised) =
            rest(&app, "POST", &format!("/dossiers/{id}/revisions"), "dpo", None).await;
        assert_eq!(status, StatusCode::CREATED, "{revised}");
        let v2 = revised["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            (revised["data"]["version"].as_i64(), revised["data"]["series_id"].as_str()),
            (Some(2), Some(id.as_str()))
        );
        assert_eq!(revised["data"]["content"]["consent"], "Xin đồng ý qua biểu mẫu đăng ký.");
        let (status, problem) =
            rest(&app, "POST", &format!("/dossiers/{id}/revisions"), "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.dossier_draft_exists"))
        );
        // Bản đã nộp vẫn y nguyên tới khi bản mới được lập.
        let (_, v1) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        assert!(v1["data"]["superseded_by"].is_null());
        let (status, _) =
            rest(&app, "POST", &format!("/dossiers/{v2}/finalize"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK);
        let (_, v1) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        assert_eq!(v1["data"]["superseded_by"], v2.as_str());
        assert_eq!(v1["data"]["status"], "submitted");
        let (status, problem) =
            rest(&app, "POST", &format!("/dossiers/{id}/revisions"), "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.dossier_superseded"))
        );

        // Xuất: mục theo thứ tự của mẫu, kèm tên theo văn bản và căn cứ.
        let (status, exported) =
            rest(&app, "GET", &format!("/dossiers/{v2}/export"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK);
        let export = &exported["data"];
        assert_eq!(export["name"], "Hồ sơ đánh giá tác động xử lý dữ liệu cá nhân");
        assert_eq!(export["missing"], json!([]));
        assert_eq!(export["items"][0]["key"], "parties");
        assert!(export["items"][0]["basis"].as_str().unwrap().contains("Điều 19"));

        let (_, listed) =
            rest(&app, "GET", &format!("/dossiers?series_id={id}&order=asc"), "dpo", None).await;
        let versions: Vec<i64> = listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["version"].as_i64().unwrap())
            .collect();
        assert_eq!(versions, [1, 2]);
        let (_, listed) = rest(&app, "GET", "/dossiers?kind=transfer_impact", "dpo", None).await;
        assert_eq!(listed["data"], json!([]));
        let (status, _) = rest(&app, "GET", "/dossiers?status=lost", "dpo", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let names = events(app.database()).await;
        assert_eq!(names.iter().filter(|name| *name == "privacy.dossier_created").count(), 2);
        assert!(names.iter().any(|name| name == "privacy.dossier_updated"));
    })
    .await
    .unwrap();
}

/// Bản nháp chưa lập thì chưa ghi nộp được; không tồn tại: 404.
#[tokio::test]
async fn ghi_nop_ban_nhap_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "transfer_impact", "title": "Lưu trên đám mây nước ngoài"});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (status, problem) =
            rest(&app, "POST", &format!("/dossiers/{id}/submission"), "dpo", Some(json!({}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.dossier_not_final"))
        );
        let (status, problem) =
            rest(&app, "POST", &format!("/dossiers/{id}/revisions"), "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.dossier_draft_exists"))
        );
        // Sổ hoạt động xử lý chỉ lưu giữ, không nộp.
        let body = json!({"kind": "processing_activities", "title": "Sổ", "content": complete_content(&app, "processing_activities").await});
        let (_, register) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let register = register["data"]["id"].as_str().unwrap().to_owned();
        rest(&app, "POST", &format!("/dossiers/{register}/finalize"), "dpo", None).await;
        let (status, problem) = rest(&app, "POST", &format!("/dossiers/{register}/submission"), "dpo", Some(json!({}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.dossier_not_filed")));
        // `null` bỏ được cả khoá không có trong bộ quy định (khoá bộ cũ đã bỏ).
        let (status, _) = rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(json!({"content": {"gone": null}}))).await;
        assert_eq!(status, StatusCode::OK);
        let missing = uuid::Uuid::now_v7();
        let (status, problem) =
            rest(&app, "GET", &format!("/dossiers/{missing}"), "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("privacy.dossier_not_found"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_ho_so_o_nut_goc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "processing_activities", "title": "Sổ"});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body.clone())).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        for (who, code) in [("ada", "permission_denied"), ("branch", "org_out_of_scope")] {
            for (method, uri, body) in [
                ("GET", "/dossiers".to_owned(), None),
                ("GET", format!("/dossiers/{id}"), None),
                ("GET", format!("/dossiers/{id}/export"), None),
                ("POST", "/dossiers".to_owned(), Some(body.clone())),
                ("PATCH", format!("/dossiers/{id}"), Some(json!({"title": "x"}))),
                ("POST", format!("/dossiers/{id}/finalize"), None),
                ("POST", format!("/dossiers/{id}/submission"), Some(json!({}))),
                ("POST", format!("/dossiers/{id}/revisions"), None),
                ("DELETE", format!("/dossiers/{id}"), None),
            ] {
                let (status, problem) = rest(&app, method, &uri, who, body).await;
                assert_eq!(
                    (status, problem["code"].as_str()),
                    (StatusCode::FORBIDDEN, Some(code)),
                    "{who} {method} {uri}"
                );
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ho_so_cach_ly_giua_khach() {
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
        let body = json!({"kind": "processing_impact", "title": "Một"});
        let (status, created) = rest(&app, "POST", "/dossiers", "dpo-one", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (_, listed) = rest(&app, "GET", "/dossiers", "dpo-two", None).await;
        assert_eq!(listed["data"], json!([]));
        for (method, uri) in [
            ("GET", format!("/dossiers/{id}")),
            ("GET", format!("/dossiers/{id}/export")),
            ("POST", format!("/dossiers/{id}/finalize")),
            ("POST", format!("/dossiers/{id}/revisions")),
            ("DELETE", format!("/dossiers/{id}")),
        ] {
            let (status, _) = rest(&app, method, &uri, "dpo-two", None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        }
        let (status, _) =
            rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo-two", Some(json!({"title": "x"})))
                .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let submission = format!("/dossiers/{id}/submission");
        let (status, _) = rest(&app, "POST", &submission, "dpo-two", Some(json!({}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Khách của chính nó vẫn còn nguyên bản nháp.
        let (status, _) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo-one", None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_ho_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let dpo = app.mcp("dpo").await.unwrap();
        let made = dpo
            .call_tool(tool(
                "privacy.create_dossier",
                json!({"kind": "transfer_impact", "title": "Đám mây"}),
            ))
            .await
            .unwrap();
        let id = made.structured_content.unwrap()["data"]["id"].as_str().unwrap().to_owned();
        let content = complete_content(&app, "transfer_impact").await;
        let updated = dpo
            .call_tool(tool("privacy.update_dossier", json!({"id": id, "content": content})))
            .await
            .unwrap();
        assert_eq!(updated.structured_content.unwrap()["data"]["status"], "draft");
        let exported =
            dpo.call_tool(tool("privacy.export_dossier", json!({"id": id}))).await.unwrap();
        assert_eq!(exported.structured_content.unwrap()["data"]["missing"], json!([]));
        let finalized =
            dpo.call_tool(tool("privacy.finalize_dossier", json!({"id": id}))).await.unwrap();
        assert_eq!(finalized.structured_content.unwrap()["data"]["status"], "final");
        let submitted = dpo
            .call_tool(tool(
                "privacy.record_dossier_submission",
                json!({"id": id, "reference": "R-1"}),
            ))
            .await
            .unwrap();
        assert_eq!(submitted.structured_content.unwrap()["data"]["status"], "submitted");
        let revised =
            dpo.call_tool(tool("privacy.revise_dossier", json!({"id": id}))).await.unwrap();
        let revised = revised.structured_content.unwrap();
        assert_eq!(revised["data"]["version"], 2);
        let draft = revised["data"]["id"].as_str().unwrap().to_owned();
        let deleted =
            dpo.call_tool(tool("privacy.delete_dossier", json!({"id": draft}))).await.unwrap();
        assert_ne!(deleted.is_error, Some(true), "{deleted:?}");
        let (status, _) = rest(&app, "GET", &format!("/dossiers/{draft}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let listed = dpo
            .call_tool(tool("privacy.list_dossiers", json!({"series_id": id, "order": "asc"})))
            .await
            .unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"][0]["id"], id.as_str());
        dpo.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Hai người cùng lập phiên bản mới một lúc: đúng một bản nháp, bên kia nhận 409.
#[tokio::test]
async fn lap_phien_ban_moi_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "processing_impact", "title": "Một", "content": complete_content(&app, "processing_impact").await});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = rest(&app, "POST", &format!("/dossiers/{id}/finalize"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK);
        let uri = format!("/dossiers/{id}/revisions");
        let (first, second) =
            tokio::join!(rest(&app, "POST", &uri, "dpo", None), rest(&app, "POST", &uri, "dpo", None));
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::CREATED, StatusCode::CONFLICT], "{} {}", first.1, second.1);
        let (_, listed) = rest(&app, "GET", &format!("/dossiers?series_id={id}"), "dpo", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

/// AI agent gọi REST (hay GraphQL, chạy cùng handler) lập / ghi nộp / bỏ nháp: chờ người duyệt (202), trạng thái không đổi
/// — như tool MCP cùng việc.
#[tokio::test]
async fn agent_goi_rest_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let robot = autoxide_kernel::access::Principal::new(
            uuid::Uuid::from_u128(0x70b0),
            ALL.map(str::to_owned),
        )
        .via_api_key(uuid::Uuid::from_u128(0x70))
        .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("dpo", 0xd90, &ALL)
            .principal("robot", robot)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"kind": "processing_impact", "title": "Một", "content": complete_content(&app, "processing_impact").await});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let etag = format!("\"{}\"", created["data"]["etag"].as_str().unwrap());
        for (method, uri) in [
            ("POST", format!("/api/v1/privacy/dossiers/{id}/finalize")),
            ("POST", format!("/api/v1/privacy/dossiers/{id}/submission")),
            ("DELETE", format!("/api/v1/privacy/dossiers/{id}")),
        ] {
            let request = match method {
                "DELETE" => app.delete(&uri),
                _ => app.post(&uri),
            };
            let answer = request
                .token("robot")
                .header("Idempotency-Key", &uuid::Uuid::now_v7().to_string())
                // Người duyệt đồng ý cho đúng phiên bản agent đã đọc.
                .header("If-Match", &etag)
                .json(json!({}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{method} {uri}: {}", answer.text());
        }
        // Tool MCP cùng việc: agent bị từ chối `approval_required`.
        let agent = app.mcp("robot").await.unwrap();
        for name in
            ["privacy.finalize_dossier", "privacy.record_dossier_submission", "privacy.delete_dossier"]
        {
            let refused = agent.call_tool(tool(name, json!({"id": id}))).await.unwrap();
            assert_eq!(refused.structured_content.unwrap()["code"], "approval_required", "{name}");
        }
        agent.cancel().await.unwrap();
        let (_, still) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        assert_eq!(still["data"]["status"], "draft");
    })
    .await
    .unwrap();
}

/// Bỏ bản nháp: chỉ nháp; bỏ xong thì lập lại được bản mới.
#[tokio::test]
async fn bo_ban_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "processing_impact", "title": "Một", "content": complete_content(&app, "processing_impact").await});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        rest(&app, "POST", &format!("/dossiers/{id}/finalize"), "dpo", None).await;
        let (status, problem) = rest(&app, "DELETE", &format!("/dossiers/{id}"), "dpo", None).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.dossier_not_draft")));
        let (_, revised) = rest(&app, "POST", &format!("/dossiers/{id}/revisions"), "dpo", None).await;
        let draft = revised["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = rest(&app, "DELETE", &format!("/dossiers/{draft}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = rest(&app, "GET", &format!("/dossiers/{draft}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, again) = rest(&app, "POST", &format!("/dossiers/{id}/revisions"), "dpo", None).await;
        assert_eq!((status, again["data"]["version"].as_i64()), (StatusCode::CREATED, Some(2)));
        assert!(events(app.database()).await.iter().any(|name| name == "privacy.dossier_deleted"));
        // Tiêu đề sai và nội dung sai: báo cùng một lần.
        let bad = json!({"title": "", "content": {"nope": "x"}});
        let draft = again["data"]["id"].as_str().unwrap().to_owned();
        let (status, problem) = rest(&app, "PATCH", &format!("/dossiers/{draft}"), "dpo", Some(bad)).await;
        assert_eq!((status, problem["errors"].as_array().map(Vec::len)), (StatusCode::UNPROCESSABLE_ENTITY, Some(2)));
    })
    .await
    .unwrap();
}

/// Lập bản mới song song với ghi nộp bản trước, và song song với lập bản nháp: không deadlock, không lỗi 500, trạng
/// thái cuối nhất quán.
#[tokio::test]
async fn ghi_dong_thoi_tren_mot_ho_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "processing_impact", "title": "Một", "content": complete_content(&app, "processing_impact").await});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let v1 = created["data"]["id"].as_str().unwrap().to_owned();
        rest(&app, "POST", &format!("/dossiers/{v1}/finalize"), "dpo", None).await;

        // Lập bản mới ‖ ghi nộp v1.
        let revise = format!("/dossiers/{v1}/revisions");
        let submit = format!("/dossiers/{v1}/submission");
        let (revised, submitted) = tokio::join!(
            rest(&app, "POST", &revise, "dpo", None),
            rest(&app, "POST", &submit, "dpo", Some(json!({"reference": "R-1"})))
        );
        assert_eq!((revised.0, submitted.0), (StatusCode::CREATED, StatusCode::OK), "{} {}", revised.1, submitted.1);
        let v2 = revised.1["data"]["id"].as_str().unwrap().to_owned();

        // Lập bản mới (từ v1) ‖ lập v2: một bên thắng, bên kia nhận 409 — không 500.
        let finalize = format!("/dossiers/{v2}/finalize");
        let (revised, finalized) = tokio::join!(
            rest(&app, "POST", &revise, "dpo", None),
            rest(&app, "POST", &finalize, "dpo", None)
        );
        assert_eq!(finalized.0, StatusCode::OK, "{}", finalized.1);
        assert_eq!(revised.0, StatusCode::CONFLICT, "{}", revised.1);
        let code = revised.1["code"].as_str().unwrap();
        assert!(code == "privacy.dossier_draft_exists" || code == "privacy.dossier_superseded", "{code}");
        let (_, v1) = rest(&app, "GET", &format!("/dossiers/{v1}"), "dpo", None).await;
        assert_eq!((v1["data"]["status"].as_str(), v1["data"]["superseded_by"].as_str()), (Some("submitted"), Some(v2.as_str())));
    })
    .await
    .unwrap();
}
