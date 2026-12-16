//! Người thành niên có người đại diện theo pháp luật (Luật 91/2025/QH15 Điều 24 khoản 2, 3; Bộ luật Dân sự 2015 Điều
//! 22–24, 136): nhân sự đặt cờ kèm căn cứ (quyết định của Toà án), gỡ được. Có cờ: đồng ý của người đại diện mới tính,
//! yêu cầu phải do người đại diện gửi thay; gỡ cờ: ngược lại.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::json;
use uuid::Uuid;

use super::{ADA, app, purpose, rest};
use crate::api::Consents;

#[tokio::test]
async fn co_nguoi_dai_dien_thi_chi_dong_y_cua_nguoi_dai_dien_tinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let own_purpose = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let their_purpose = purpose(&app, "photos").await["id"].as_str().unwrap().to_owned();
        let ada = Uuid::from_u128(ADA);
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        let body = json!({"kind": "user", "value": ada.to_string()});
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let uri = format!("/subjects/{ada}/representative");

        // Cần permission ghi đồng ý; căn cứ không rỗng.
        let basis = json!({"basis": "Decision 15/2026/QD-TA of the People's Court of District 1"});
        let (status, _) = rest(&app, "PUT", &uri, "ada", Some(basis.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = rest(&app, "PUT", &uri, "dpo", Some(json!({"basis": " "}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let (status, subject) = rest(&app, "PUT", &uri, "dpo", Some(basis)).await;
        assert_eq!(status, StatusCode::OK, "{subject}");
        assert_eq!(subject["data"]["requires"], "guardian");
        assert_eq!(
            subject["data"]["representative_basis"],
            "Decision 15/2026/QD-TA of the People's Court of District 1"
        );

        // Chính người đó đồng ý: không tính.
        let grant = json!({"granted": true, "notice_version": 1, "channel": "web"});
        let (_, state) =
            rest(&app, "PUT", &format!("/me/consents/{own_purpose}"), "ada", Some(grant)).await;
        assert_eq!(state["data"]["effective"], false, "{state}");
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        // Người đại diện đồng ý: tính.
        let by_representative = json!({
            "granted": true, "notice_version": 1, "channel": "paper", "evidence": "signed form 7",
            "guardian": {"relation": "court_appointed", "name": "Nguyen Van Binh"},
        });
        let (status, state) = rest(
            &app,
            "PUT",
            &format!("/subjects/{ada}/consents/{their_purpose}"),
            "dpo",
            Some(by_representative.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["data"]["effective"], true, "{state}");
        assert!(consents.has_consent(&tenant, ada, "photos").await.unwrap());

        // Yêu cầu: người đại diện gửi thay được; tự gửi (không phải loại chỉ làm dừng xử lý) thì 409.
        let request = json!({"user_id": ada, "kind": "access", "channel": "paper"});
        let (status, problem) = rest(&app, "POST", "/requests", "dpo", Some(request.clone())).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.guardian_required")),
            "{problem}"
        );
        let mut by_guardian = request.clone();
        by_guardian["guardian"] = json!({"relation": "court_appointed", "name": "Nguyen Van Binh"});
        let (status, created) =
            rest(&app, "POST", "/requests", "dpo", Some(by_guardian.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        // Bản xuất dữ liệu của người dùng có căn cứ đã ghi.
        let exported = crate::subjects::export_user(&tenant, ada).await.unwrap();
        assert_eq!(
            exported["representative_basis"],
            "Decision 15/2026/QD-TA of the People's Court of District 1"
        );

        // Gỡ cờ: ngược lại — đồng ý của người đại diện thôi tính; đồng ý người đó đưa ra lúc còn cờ cũng không tự có
        // hiệu lực: phải đồng ý lại.
        let (status, subject) = rest(&app, "PUT", &uri, "dpo", Some(json!({"basis": null}))).await;
        assert_eq!(status, StatusCode::OK, "{subject}");
        assert_eq!(subject["data"]["requires"], "subject");
        assert!(subject["data"]["representative_basis"].is_null());
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(!consents.has_consent(&tenant, ada, "photos").await.unwrap());
        let grant = json!({"granted": true, "notice_version": 1, "channel": "web"});
        let (_, state) =
            rest(&app, "PUT", &format!("/me/consents/{own_purpose}"), "ada", Some(grant)).await;
        assert_eq!(state["data"]["effective"], true, "{state}");
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        let (status, problem) = rest(
            &app,
            "PUT",
            &format!("/subjects/{ada}/consents/{their_purpose}"),
            "dpo",
            Some(by_representative),
        )
        .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.not_a_child"))
        );
        let (status, problem) = rest(&app, "POST", "/requests", "dpo", Some(by_guardian)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.not_a_child"))
        );
        let (status, created) = rest(&app, "POST", "/requests", "dpo", Some(request)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        // Đặt cờ lại (người đại diện khác): đồng ý của người đại diện cũ không sống lại, của chính người đó thôi tính.
        let basis = json!({"basis": "Decision 2/2027/QD-TA"});
        let (status, _) = rest(&app, "PUT", &uri, "dpo", Some(basis)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(!consents.has_consent(&tenant, ada, "photos").await.unwrap());
    })
    .await
    .unwrap();
}

/// Tool MCP đặt / gỡ cờ cùng service, cùng permission.
#[tokio::test]
async fn tool_mcp_nguoi_dai_dien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = Uuid::from_u128(ADA);
        let body = json!({"kind": "user", "value": ada.to_string()});
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let dpo = app.mcp("dpo").await.unwrap();
        let name = "privacy.set_subject_representative";
        let input = json!({"id": ada, "basis": "Court decision 3/2026"});
        let set = dpo.call_tool(tool(name, input.clone())).await.unwrap();
        let set = set.structured_content.unwrap();
        assert_eq!(set["data"]["requires"], "guardian", "{set}");
        let cleared = dpo.call_tool(tool(name, json!({"id": ada, "basis": null}))).await.unwrap();
        let cleared = cleared.structured_content.unwrap();
        assert_eq!(cleared["data"]["requires"], "subject", "{cleared}");
        dpo.cancel().await.unwrap();
        // Người không có permission: tool không có hay bị từ chối.
        let ada_client = app.mcp("ada").await.unwrap();
        let denied = ada_client.call_tool(tool(name, input)).await;
        assert!(denied.is_err() || denied.unwrap().is_error == Some(true));
        ada_client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
