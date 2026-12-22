//! Căn cứ xử lý của mục đích (Luật 91/2025/QH15 Điều 19 khoản 1) và căn cứ từ chối yêu cầu (Điều 10 khoản 1, Điều 14
//! khoản 2) — trên database gate đang chọn.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, app, rest};
use crate::api::Consents;

/// Mục đích dựa trên hợp đồng `orders.fulfilment` do `dpo` khai.
async fn contract_purpose(app: &autoxide_testkit::TestApp) -> Value {
    let body = json!({
        "key": "orders.fulfilment", "name": "Deliver orders",
        "notice": "We use your address to deliver what you bought.", "data_kinds": ["address"],
        "legal_basis": "contract", "basis_detail": "Terms of sale, section 3",
    });
    let (status, created) = rest(app, "POST", "/purposes", "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"].clone()
}

#[tokio::test]
async fn muc_dich_dua_tren_hop_dong_khong_xin_dong_y() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Danh sách căn cứ là dữ liệu có ngày hiệu lực.
        let (_, rules) = rest(&app, "GET", "/rules", "ada", None).await;
        let bases = rules["data"][0]["legal_bases"].as_array().unwrap().clone();
        let contract = bases.iter().find(|basis| basis["key"] == "contract").unwrap();
        assert_eq!(contract["purpose"].as_bool(), Some(true));
        assert_eq!(contract["refuses"], json!(["delete", "withdraw_consent", "restrict", "object"]));
        assert!(contract["basis"].as_str().unwrap().contains("Điều 19 khoản 1 điểm d"), "{contract}");

        // Thiếu chi tiết / căn cứ lạ / chi tiết cho `consent`: mọi lỗi một lần.
        let bad = json!({"key": "x.y", "name": "X", "notice": "N", "legal_basis": "contract"});
        let (status, problem) = rest(&app, "POST", "/purposes", "dpo", Some(bad)).await;
        assert_eq!((status, problem["errors"][0]["field"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("basis_detail")));
        for bad in [
            json!({"key": "x.y", "name": "X", "notice": "N", "legal_basis": "others_rights", "basis_detail": "d"}),
            json!({"key": "x.y", "name": "X", "notice": "N", "legal_basis": "whim", "basis_detail": "d"}),
        ] {
            let (status, problem) = rest(&app, "POST", "/purposes", "dpo", Some(bad)).await;
            assert_eq!((status, problem["errors"][0]["field"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("legal_basis")));
        }
        let bad = json!({"key": "x.y", "name": "X", "notice": "N", "basis_detail": "d"});
        let (status, _) = rest(&app, "POST", "/purposes", "dpo", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let purpose = contract_purpose(&app).await;
        let id = purpose["id"].as_str().unwrap().to_owned();
        assert_eq!(
            (purpose["notice"]["legal_basis"].as_str(), purpose["notice"]["basis_detail"].as_str()),
            (Some("contract"), Some("Terms of sale, section 3"))
        );
        // Không cần đồng ý: xử lý được ngay; xin đồng ý bị từ chối.
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        let ada = Uuid::from_u128(ADA);
        assert!(consents.has_consent(&tenant, ada, "orders.fulfilment").await.unwrap());
        let grant = json!({"granted": true, "notice_version": 1});
        let (status, problem) = rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(grant)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.consent_not_basis")));

        // Phản đối: dừng ngay; từ chối có căn cứ thì xử lý lại.
        let object = json!({"kind": "object", "purpose_id": id});
        let (_, request) = rest(&app, "POST", "/me/requests", "ada", Some(object)).await;
        let request = request["data"]["id"].as_str().unwrap().to_owned();
        assert!(!consents.has_consent(&tenant, ada, "orders.fulfilment").await.unwrap());
        assert!(consents.is_restricted(&tenant, ada, "orders.fulfilment").await.unwrap());
        let reject = json!({"outcome": "rejected", "resolution": "We need it to deliver your order.", "refusal_basis": "contract"});
        let (status, closed) = rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", Some(reject)).await;
        assert_eq!((status, closed["data"]["refusal_basis"].as_str()), (StatusCode::OK, Some("contract")), "{closed}");
        assert!(consents.has_consent(&tenant, ada, "orders.fulfilment").await.unwrap());

        // Đổi căn cứ sang đồng ý: phải xin lại (không được "chỉ sửa câu chữ").
        let notice = json!({"text": "Now by consent.", "data_kinds": ["address"], "legal_basis": "consent", "reconsent": false});
        let (status, problem) = rest(&app, "POST", &format!("/purposes/{id}/notices"), "dpo", Some(notice)).await;
        assert_eq!((status, problem["errors"][0]["field"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("reconsent")));
        // Cùng căn cứ, không nêu lại: giữ căn cứ và chi tiết.
        let notice = json!({"text": "Delivered by our carrier.", "data_kinds": ["address"], "reconsent": false});
        let (status, published) = rest(&app, "POST", &format!("/purposes/{id}/notices"), "dpo", Some(notice)).await;
        assert_eq!(status, StatusCode::CREATED, "{published}");
        assert_eq!(
            (published["data"]["notice"]["legal_basis"].as_str(), published["data"]["notice"]["basis_detail"].as_str()),
            (Some("contract"), Some("Terms of sale, section 3"))
        );

        // Hồ sơ điền sẵn mục căn cứ / đồng ý.
        let body = json!({"kind": "processing_impact", "title": "Đơn hàng", "prefill": true});
        let (status, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let line = created["data"]["content"]["consent"].as_str().unwrap_or_default().to_owned();
        assert!(line.contains("orders.fulfilment") && line.contains("Điều 19 khoản 1 điểm d") && line.contains("Terms of sale"), "{line}");
    })
    .await
    .unwrap();
}

/// Từ chối xoá, rút đồng ý, hạn chế, phản đối phải nêu căn cứ từ chối; đóng `completed` không được nêu.
#[tokio::test]
async fn tu_choi_xoa_phai_dan_can_cu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, request) = rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "delete"}))).await;
        let id = request["data"]["id"].as_str().unwrap().to_owned();
        let close = |body: Value| {
            let app = &app;
            let id = id.clone();
            async move { rest(app, "POST", &format!("/requests/{id}/close"), "dpo", Some(body)).await }
        };
        let (status, problem) = close(json!({"outcome": "rejected", "resolution": "No."})).await;
        assert_eq!((status, problem["errors"][0]["field"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("refusal_basis")));
        let (status, _) = close(json!({"outcome": "rejected", "resolution": "No.", "refusal_basis": "consent"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = close(json!({"outcome": "completed", "resolution": "Done.", "refusal_basis": "contract"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let body = json!({"outcome": "rejected", "resolution": "Accounting law keeps invoices 10 years.", "refusal_basis": "legal_obligation"});
        let (status, closed) = close(body).await;
        assert_eq!((status, closed["data"]["refusal_basis"].as_str()), (StatusCode::OK, Some("legal_obligation")));
        // Loại khác: từ chối không bắt căn cứ.
        let (_, other) = rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "rectify"}))).await;
        let other = other["data"]["id"].as_str().unwrap().to_owned();
        let body = json!({"outcome": "rejected", "resolution": "The data is correct."});
        let (status, _) = rest(&app, "POST", &format!("/requests/{other}/close"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Căn cứ từ chối theo loại: `others_rights` chỉ cho xoá; loại khác bốn loại không nhận căn cứ; mọi lỗi báo một lần.
#[tokio::test]
async fn can_cu_tu_choi_theo_loai_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let submit = async |kind: &str| {
            let (_, made) = rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": kind}))).await;
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        let withdraw = submit("withdraw_consent").await;
        let body = json!({"outcome": "rejected", "resolution": "No.", "refusal_basis": "others_rights"});
        let (status, problem) = rest(&app, "POST", &format!("/requests/{withdraw}/close"), "dpo", Some(body)).await;
        assert_eq!((status, problem["errors"][0]["field"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("refusal_basis")));
        let access = submit("access").await;
        let body = json!({"outcome": "rejected", "resolution": "No.", "refusal_basis": "contract"});
        let (status, _) = rest(&app, "POST", &format!("/requests/{access}/close"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // Thiếu cả `resolution` lẫn `refusal_basis`: hai lỗi trong một lần trả lời.
        let delete = submit("delete").await;
        let body = json!({"outcome": "rejected", "resolution": ""});
        let (status, problem) = rest(&app, "POST", &format!("/requests/{delete}/close"), "dpo", Some(body)).await;
        assert_eq!((status, problem["errors"].as_array().map(Vec::len)), (StatusCode::UNPROCESSABLE_ENTITY, Some(2)), "{problem}");
        let body = json!({"outcome": "rejected", "resolution": "Others' rights.", "refusal_basis": "others_rights"});
        let (status, _) = rest(&app, "POST", &format!("/requests/{delete}/close"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Thông báo công khai nêu căn cứ; chủ thể chưa đăng ký được xử lý cho mục đích không dựa trên đồng ý (như `has_consent`).
#[tokio::test]
async fn thong_bao_neu_can_cu_va_chu_the_chua_dang_ky() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        contract_purpose(&app).await;
        let answer = app
            .request(
                autoxide_testkit::http::Method::GET,
                "/api/v1/privacy/notices/orders.fulfilment",
            )
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"]["legal_basis"], "contract");
        let subjects = app.api::<dyn autoxide_kernel::privacy::SubjectConsents>().unwrap();
        let tenant = app.default_tenant();
        let notice = subjects.current_notice(&tenant, "orders.fulfilment").await.unwrap();
        assert!(!notice.needs_consent);
        let stranger = autoxide_kernel::privacy::Subject::Email("nobody@example.com".to_owned());
        assert!(
            subjects.has_subject_consent(&tenant, &stranger, "orders.fulfilment").await.unwrap()
        );
    })
    .await
    .unwrap();
}
