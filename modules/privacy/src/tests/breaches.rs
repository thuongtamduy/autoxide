//! Sổ sự cố lộ lọt: hạn báo theo luật, ghi đã báo, đóng, nhắc hạn, cách ly giữa khách.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use super::{ALL, app, events, rest};

fn at(value: &Value) -> Timestamp {
    Timestamp::parse_rfc3339(value.as_str().unwrap()).unwrap()
}

pub(super) fn breach(special_data: bool) -> Value {
    json!({
        "title": "Exported customer list sent to a wrong address",
        "description": "On 5 June a staff member emailed the customer list to an outside address.",
        "severity": "high",
        "data_kinds": ["email", "location"],
        "special_data": special_data,
        "subjects_affected": 120,
        "consequences": "Spam, phishing.",
        "measures": "Asked the recipient to delete it.",
        "contact": "dpo@example.com",
    })
}

#[tokio::test]
async fn ghi_su_co_han_bao_va_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, created) = rest(&app, "POST", "/breaches", "dpo", Some(breach(true))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let data = created["data"].clone();
        let id = data["id"].as_str().unwrap().to_owned();
        // Luật 91/2025 Điều 23 khoản 1: báo cơ quan chuyên trách chậm nhất 72 giờ; NĐ 356/2025 Điều 29 khoản 1 điểm a:
        // dữ liệu vị trí, báo chủ thể trong 72 giờ.
        let detected = at(&data["detected_at"]);
        assert_eq!(at(&data["authority_due_at"]), detected + Duration::from_hours(72));
        assert_eq!(at(&data["subjects_due_at"]), detected + Duration::from_hours(72));
        assert_eq!(data["status"], "open");

        // Mọi lỗi báo một lần.
        let bad = json!({"title": "", "description": "x", "severity": "huge", "contact": "", "subjects_affected": -1});
        let (status, problem) = rest(&app, "POST", "/breaches", "dpo", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"].as_array().unwrap().len(), 4, "{problem}");

        let (status, problem) =
            rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(json!({"status": "closed"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.breach_notification_pending"))
        );
        let (status, contained) =
            rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(json!({"status": "contained"}))).await;
        assert_eq!((status, contained["data"]["status"].as_str()), (StatusCode::OK, Some("contained")));

        let uri = format!("/breaches/{id}/notifications");
        let authority = json!({"target": "authority", "reference": "A05-2026-001"});
        let (status, notified) = rest(&app, "POST", &uri, "dpo", Some(authority)).await;
        assert_eq!(status, StatusCode::OK, "{notified}");
        assert_eq!(notified["data"]["authority_reference"], "A05-2026-001");
        let (status, _) = rest(&app, "POST", &uri, "dpo", Some(json!({"target": "subjects"}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let subjects = json!({"target": "subjects", "method": "individual"});
        let (status, _) = rest(&app, "POST", &uri, "dpo", Some(subjects)).await;
        assert_eq!(status, StatusCode::OK);

        // Chưa lập biên bản xác nhận vi phạm (Luật 91/2025 Điều 23 khoản 2): chưa đóng được; nêu một nửa biên bản: 422.
        let (status, problem) =
            rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(json!({"status": "closed"}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.breach_confirmation_missing")));
        let half = json!({"confirmation_reference": "BB-2026-014"});
        let (status, problem) = rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(half)).await;
        assert_eq!((status, problem["errors"][0]["field"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("confirmed_at")));
        let close = json!({"status": "closed", "confirmation_reference": "BB-2026-014", "confirmed_at": Timestamp::now()});
        let (status, closed) = rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        assert!(closed["data"]["closed_at"].is_string());
        assert_eq!(closed["data"]["confirmation_reference"], "BB-2026-014");
        let (status, problem) =
            rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(json!({"severity": "low"}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.breach_closed")));

        let (_, listed) = rest(&app, "GET", "/breaches?status=closed", "dpo", None).await;
        assert_eq!(listed["data"][0]["id"], id.as_str());
        let (status, got) = rest(&app, "GET", &format!("/breaches/{id}"), "dpo", None).await;
        assert_eq!((status, got["data"]["data_kinds"].clone()), (StatusCode::OK, json!(["email", "location"])));

        for (who, code) in [("ada", "permission_denied"), ("branch", "org_out_of_scope")] {
            let (status, problem) = rest(&app, "GET", "/breaches", who, None).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)), "{who}");
            let (status, problem) = rest(&app, "GET", &format!("/breaches/{id}"), who, None).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)), "{who}");
            let (status, problem) = rest(&app, "POST", "/breaches", who, Some(breach(false))).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)), "{who}");
        }
    })
    .await
    .unwrap();
}

/// Không có dữ liệu vị trí / sinh trắc học: không có hạn báo chủ thể; đóng được khi đã báo cơ quan. Bật
/// `special_data` sau thì hạn báo chủ thể xuất hiện.
#[tokio::test]
async fn han_bao_chu_the_theo_loai_du_lieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) = rest(&app, "POST", "/breaches", "dpo", Some(breach(false))).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        assert!(created["data"]["subjects_due_at"].is_null());
        let (_, updated) = rest(
            &app,
            "PATCH",
            &format!("/breaches/{id}"),
            "dpo",
            Some(json!({"special_data": true})),
        )
        .await;
        assert!(updated["data"]["subjects_due_at"].is_string());
        let authority = json!({"target": "authority"});
        rest(&app, "POST", &format!("/breaches/{id}/notifications"), "dpo", Some(authority)).await;
        // Tắt `special_data` cùng lúc đóng: hết hạn báo chủ thể, đóng được.
        let close = json!({"status": "closed", "special_data": false, "confirmation_reference": "BB-1", "confirmed_at": Timestamp::now()});
        let (status, closed) =
            rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
    })
    .await
    .unwrap();
}

/// Sự cố phát hiện từ 4 ngày trước, chưa báo: job ghi một lời nhắc quá hạn.
#[tokio::test]
async fn nhac_han_bao_su_co() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut body = breach(false);
        body["detected_at"] = json!(Timestamp::now() - Duration::from_days(4));
        let (status, _) = rest(&app, "POST", "/breaches", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
        app.run_jobs().await.unwrap();
        app.run_jobs().await.unwrap();
        let count = events(app.database())
            .await
            .iter()
            .filter(|name| *name == "privacy.breach_deadline")
            .count();
        assert_eq!(count, 1);
    })
    .await
    .unwrap();
}

/// Bật `special_data` khi cả hai hạn báo (cùng 72 giờ) đã qua: hạn báo chủ thể vừa xuất hiện được nhắc, dù hạn báo cơ quan
/// trùng giờ đã nhắc rồi.
#[tokio::test]
async fn bat_du_lieu_dac_biet_muon_thi_nhac_han_bao_chu_the() {
    for authority_told in [false, true] {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let (_, created) = rest(&app, "POST", "/breaches", "dpo", Some(breach(false))).await;
            let path = format!("/breaches/{}", created["data"]["id"].as_str().unwrap());
            let reminders = async || {
                while app.run_jobs().await.unwrap() > 0 {}
                let names = events(app.database()).await;
                names.iter().filter(|name| *name == "privacy.breach_deadline").count()
            };
            for _ in 0..80 {
                app.clock().advance(Duration::from_hours(1));
                reminders().await;
            }
            assert_eq!(reminders().await, 2, "báo cơ quan: sắp tới hạn, quá hạn");
            if authority_told {
                let body = json!({"target": "authority"});
                rest(&app, "POST", &format!("{path}/notifications"), "dpo", Some(body)).await;
            }
            let (status, body) =
                rest(&app, "PATCH", &path, "dpo", Some(json!({"special_data": true}))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            app.clock().advance(Duration::from_hours(2));
            assert_eq!(reminders().await, 3, "{authority_told}");
            app.clock().advance(Duration::from_hours(24));
            assert_eq!(reminders().await, 3, "một lần");
        })
        .await
        .unwrap();
    }
}

/// Hai khách: nhân sự của khách này không thấy, không sửa được sự cố và yêu cầu của khách kia.
#[tokio::test]
async fn cach_ly_giua_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant_dedicated("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .user_in("one", "ada-one", 0xada, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, created) =
            rest(&app, "POST", "/breaches", "dpo-one", Some(breach(false))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (_, request) =
            rest(&app, "POST", "/me/requests", "ada-one", Some(json!({"kind": "access"}))).await;
        let request = request["data"]["id"].as_str().unwrap().to_owned();

        let (_, listed) = rest(&app, "GET", "/breaches", "dpo-two", None).await;
        assert_eq!(listed["data"], json!([]));
        let (status, _) = rest(&app, "GET", &format!("/breaches/{id}"), "dpo-two", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = rest(
            &app,
            "PATCH",
            &format!("/breaches/{id}"),
            "dpo-two",
            Some(json!({"severity": "low"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, listed) = rest(&app, "GET", "/requests", "dpo-two", None).await;
        assert_eq!(listed["data"], json!([]));
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{request}/export"), "dpo-two", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let close = json!({"outcome": "completed", "resolution": "x"});
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{request}/close"), "dpo-two", Some(close)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Khách của chính nó vẫn thấy.
        let (_, listed) = rest(&app, "GET", "/breaches", "dpo-one", None).await;
        assert_eq!(listed["data"][0]["id"], id.as_str());
    })
    .await
    .unwrap();
}

/// Tool MCP của sổ sự cố.
#[tokio::test]
async fn tool_mcp_su_co() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let dpo = app.mcp("dpo").await.unwrap();
        let made = dpo.call_tool(tool("privacy.record_breach", breach(false))).await.unwrap();
        let made = made.structured_content.unwrap();
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let note = json!({"id": id, "target": "authority", "reference": "R-1"});
        let notified =
            dpo.call_tool(tool("privacy.record_breach_notification", note)).await.unwrap();
        assert!(notified.structured_content.unwrap()["data"]["authority_notified_at"].is_string());
        let listed =
            dpo.call_tool(tool("privacy.list_breaches", json!({"status": "open"}))).await.unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"][0]["id"], id.as_str());
        dpo.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Lần báo không ghi lùi trước lúc phát hiện, không ghi đè; không bỏ `special_data` khi hạn báo chủ thể đã qua mà
/// chưa báo.
#[tokio::test]
async fn khong_sua_lan_bao_da_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut body = breach(true);
        body["detected_at"] = json!(Timestamp::now() - Duration::from_days(5));
        let (_, created) = rest(&app, "POST", "/breaches", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let uri = format!("/breaches/{id}/notifications");
        let early = json!({"target": "authority", "notified_at": Timestamp::now() - Duration::from_days(6)});
        let (status, _) = rest(&app, "POST", &uri, "dpo", Some(early)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = rest(&app, "POST", &uri, "dpo", Some(json!({"target": "authority"}))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem) = rest(&app, "POST", &uri, "dpo", Some(json!({"target": "authority"}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.breach_already_notified")));
        let lower = json!({"special_data": false});
        let (status, problem) = rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(lower)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.breach_notification_overdue"))
        );
    })
    .await
    .unwrap();
}

/// Nghị định 356/2025 Điều 29 khoản 3: không báo kịp từng người thì báo công khai, rồi gửi từng người ngay khi có thể —
/// báo công khai chưa xong nghĩa vụ: chưa đóng được tới khi ghi lần báo từng người.
#[tokio::test]
async fn bao_cong_khai_roi_bao_tung_nguoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) = rest(&app, "POST", "/breaches", "dpo", Some(breach(true))).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let uri = format!("/breaches/{id}/notifications");
        let (status, _) =
            rest(&app, "POST", &uri, "dpo", Some(json!({"target": "authority"}))).await;
        assert_eq!(status, StatusCode::OK);
        let public = json!({"target": "subjects", "method": "public"});
        let (status, notified) = rest(&app, "POST", &uri, "dpo", Some(public.clone())).await;
        assert_eq!(status, StatusCode::OK, "{notified}");
        assert_eq!(notified["data"]["subjects_notice_method"], "public");
        assert!(notified["data"]["subjects_individually_notified_at"].is_null());

        let close = json!({"status": "closed", "confirmation_reference": "BB-2", "confirmed_at": Timestamp::now()});
        let (status, problem) =
            rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(close.clone())).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.breach_notification_pending"))
        );
        // Báo công khai lần nữa: đã ghi rồi.
        let (status, problem) = rest(&app, "POST", &uri, "dpo", Some(public)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.breach_already_notified"))
        );

        let individual = json!({"target": "subjects", "method": "individual"});
        let (status, notified) = rest(&app, "POST", &uri, "dpo", Some(individual.clone())).await;
        assert_eq!(status, StatusCode::OK, "{notified}");
        // Lần báo công khai (đúng hạn) vẫn giữ; lần báo từng người ghi riêng.
        assert_eq!(notified["data"]["subjects_notice_method"], "public");
        assert!(notified["data"]["subjects_notified_at"].is_string());
        assert!(notified["data"]["subjects_individually_notified_at"].is_string());
        let (status, problem) = rest(&app, "POST", &uri, "dpo", Some(individual)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.breach_already_notified"))
        );

        let (status, closed) =
            rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
    })
    .await
    .unwrap();
}

/// Báo từng người ngay từ đầu: không cần thêm gì; báo công khai sau đó không còn ý nghĩa và bị từ chối.
#[tokio::test]
async fn bao_tung_nguoi_truoc_thi_khong_bao_cong_khai_nua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) = rest(&app, "POST", "/breaches", "dpo", Some(breach(true))).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let uri = format!("/breaches/{id}/notifications");
        let individual = json!({"target": "subjects", "method": "individual"});
        let (status, notified) = rest(&app, "POST", &uri, "dpo", Some(individual)).await;
        assert_eq!(status, StatusCode::OK, "{notified}");
        assert_eq!(
            notified["data"]["subjects_notified_at"],
            notified["data"]["subjects_individually_notified_at"]
        );
        let public = json!({"target": "subjects", "method": "public"});
        let (status, problem) = rest(&app, "POST", &uri, "dpo", Some(public)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.breach_already_notified"))
        );
    })
    .await
    .unwrap();
}

/// Hai lần ghi "đã báo từng người" cùng lúc sau lần báo công khai: một lần được nhận, lần kia 409 — không ghi đè.
#[tokio::test]
async fn bao_tung_nguoi_dong_thoi_chi_ghi_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) = rest(&app, "POST", "/breaches", "dpo", Some(breach(true))).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let uri = format!("/breaches/{id}/notifications");
        let public = json!({"target": "subjects", "method": "public"});
        assert_eq!(rest(&app, "POST", &uri, "dpo", Some(public)).await.0, StatusCode::OK);
        let individual = json!({"target": "subjects", "method": "individual"});
        let (a, b) = tokio::join!(
            rest(&app, "POST", &uri, "dpo", Some(individual.clone())),
            rest(&app, "POST", &uri, "dpo", Some(individual)),
        );
        let mut statuses = [a.0, b.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT], "{} {}", a.1, b.1);
    })
    .await
    .unwrap();
}

/// Hồ sơ sự cố đã đóng quá hạn lưu (5 năm từ khi khắc phục xong — NĐ 356/2025 Điều 29 khoản 1 điểm c) bị job xoá,
/// ở mọi khách; sự cố đóng chưa đủ hạn hay còn mở thì giữ.
#[tokio::test]
async fn xoa_ho_so_su_co_qua_han_luu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut ids = Vec::new();
        for (index, close) in [true, true, false].into_iter().enumerate() {
            let body = json!({
                "title": format!("Breach {index}"), "description": "Lost laptop.", "severity": "low",
                "contact": "dpo@example.com",
            });
            let (status, created) = rest(&app, "POST", "/breaches", "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            if close {
                let uri = format!("/breaches/{id}/notifications");
                let (status, _) = rest(&app, "POST", &uri, "dpo", Some(json!({"target": "authority"}))).await;
                assert_eq!(status, StatusCode::OK);
                let body = json!({"status": "closed", "confirmation_reference": "BB", "confirmed_at": Timestamp::now()});
                let (status, closed) = rest(&app, "PATCH", &format!("/breaches/{id}"), "dpo", Some(body)).await;
                assert_eq!(status, StatusCode::OK, "{closed}");
            }
            ids.push(id.parse::<uuid::Uuid>().unwrap());
        }
        // Lùi lúc đóng: sự cố 0 đóng 6 năm trước, sự cố 1 đóng 4 năm trước.
        let sweep = autoxide_testkit::all_tenants(app.database());
        let transaction = sweep.begin_write().await.unwrap();
        for (id, years) in [(ids[0], 6), (ids[1], 4)] {
            let at = Timestamp::now() - Duration::from_days(365 * years);
            transaction
                .update::<crate::entity::Breach>()
                .set(crate::entity::Breach::CLOSED_AT, Some(at))
                .filter(crate::entity::Breach::ID.eq(id))
                .exec()
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();

        let rules = crate::rules::Rules::vietnam().unwrap();
        assert_eq!(crate::breaches::purge_expired(&sweep, &rules).await.unwrap(), 1);
        let (status, _) = rest(&app, "GET", &format!("/breaches/{}", ids[0]), "dpo", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        for id in &ids[1..] {
            let (status, _) = rest(&app, "GET", &format!("/breaches/{id}"), "dpo", None).await;
            assert_eq!(status, StatusCode::OK);
        }
        // Chạy lại: không còn gì để xoá.
        assert_eq!(crate::breaches::purge_expired(&sweep, &rules).await.unwrap(), 0);
    })
    .await
    .unwrap();
}
