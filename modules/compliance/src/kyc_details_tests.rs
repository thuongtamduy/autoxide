//! Định danh người bán theo NĐ 248/2026 Điều 18 (LG-3c) và cổng KYC không mở khi quy tắc hỏng (cả SQLite và
//! Postgres).

use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::identity::{OutcomeStatus, VerificationOutcome};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::api::{Activity, KycGate, Subject};
use crate::tests::{app, call, callback, run_jobs, start};

fn params(error: &autoxide_kernel::error::Error) -> serde_json::Value {
    error.params().map(|(name, value)| (name.to_owned(), json!(value))).collect()
}

/// Thân quy tắc `kyc.required_activities` không đọc được (gói nhập hỏng): cổng báo lỗi, không coi là "không cần
/// định danh" (trước đây fail-open).
#[tokio::test]
async fn quy_tac_kyc_hong_thi_cong_bao_loi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let at = Timestamp::now();
        let control = autoxide_testkit::control_plane(app.database(), "compliance");
        let transaction = control.begin_write().await.unwrap();
        transaction
            .insert(crate::entity::rule::Model {
                id: Uuid::now_v7(),
                jurisdiction: "vn".to_owned(),
                key: "kyc.required_activities".to_owned(),
                version: 90,
                effective_from: at - Duration::from_hours(1),
                effective_to: None,
                body: "{not json".to_owned(),
                legal_basis: "Thử quy tắc hỏng.".to_owned(),
                needs_legal_review: true,
                source: "import".to_owned(),
                imported_at: at,
            })
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let gate = app.api::<dyn KycGate>().unwrap();
        let alice = Subject::User(Uuid::from_u128(2));
        let error = gate.require_verified(DEFAULT_TENANT, alice, Activity::Sell).await.unwrap_err();
        assert_eq!(error.code(), "internal_error", "{error:?}");
    })
    .await
    .unwrap();
}

/// Quy tắc đòi mục Điều 18 (nhập với ngày hiệu lực đã qua để thử trước 01/01/2027): người đã định danh bằng hộ
/// chiếu nhưng thiếu nước cấp và hạn không bán được (`incomplete`, nêu mục thiếu), việc khác vẫn được; người duyệt
/// ghi mục đã đối chiếu thì bán được, hạn hồ sơ rút theo hạn hộ chiếu. Hạn hộ chiếu dưới 6 tháng tính từ ngày xác
/// thực vẫn bị chặn. API key không ghi được; đầu vào sai báo một lần.
#[tokio::test]
async fn ban_hang_can_du_muc_dieu_18() {
    TestDatabase::run(async |test| {
        let (app, verifier) = app(test).await;
        let pack = json!({"pack": {"jurisdiction": "vn", "rules": [{
            "key": "kyc.required_activities", "version": 9,
            "effective_from": "2026-11-01T00:00:00+07:00", "effective_to": null,
            "body": {"sell": true, "livestream": true, "affiliate": true, "valid_days": 730,
                     "seller_details": {"individual": ["birth_date"],
                                        "organization": ["address", "representative_name"]},
                     "passport_min_valid_months": 6},
            "legal_basis": "Thử — NĐ 248/2026 Điều 18, cần đối chiếu văn bản gốc."
        }]}});
        let (status, imported) = call(&app, "POST", "/rules", "staff", Some(pack)).await;
        assert_eq!(status, StatusCode::OK, "{imported}");

        let (profile, reference) = start(&app, "alice").await;
        let outcome = VerificationOutcome::new(&reference, OutcomeStatus::Verified)
            .verified_name("JANE DOE")
            .document("passport", "C1234567")
            .birth_date(Date::new(1990, 5, 1).unwrap());
        verifier.complete_with(outcome);
        assert_eq!(callback(&app, &reference).await, StatusCode::NO_CONTENT);
        run_jobs(&app).await;

        let gate = app.api::<dyn KycGate>().unwrap();
        let alice = || Subject::User(Uuid::from_u128(2));
        let refused =
            gate.require_verified(DEFAULT_TENANT, alice(), Activity::Sell).await.unwrap_err();
        assert_eq!(refused.code(), "compliance.kyc_required");
        let problem = params(&refused);
        assert_eq!(problem["profile_status"], "incomplete", "{problem}");
        assert_eq!(problem["missing"], "document_country, document_expires_on", "{problem}");
        // Định danh vẫn là định danh: việc không phải bán hàng không bị chặn.
        gate.require_verified(DEFAULT_TENANT, alice(), Activity::Livestream).await.unwrap();

        let uri = format!("/kyc/profiles/{profile}/details");
        let soon = (Timestamp::now() + Duration::from_hours(24 * 30)).date_utc();
        let body = json!({"document_country": "us", "document_expires_on": soon.to_string()});
        let (status, denied) = call(&app, "PUT", &uri, "robot", Some(body.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
        assert_eq!(denied["code"], "compliance.session_required");
        let bad = json!({"birth_date": "01/05/1990", "document_country": "USA"});
        let (status, problem) = call(&app, "PUT", &uri, "admin", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");

        // Hộ chiếu còn chưa tới 6 tháng: vẫn chặn.
        let (status, short) = call(&app, "PUT", &uri, "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{short}");
        assert_eq!(short["data"]["document_country"], "US");
        assert_eq!(short["data"]["birth_date"], "1990-05-01");
        let refused =
            gate.require_verified(DEFAULT_TENANT, alice(), Activity::Sell).await.unwrap_err();
        let problem = params(&refused);
        assert_eq!(problem["missing"], "document_expires_on", "{problem}");
        // Hồ sơ không sống lâu hơn hộ chiếu.
        let expires: Timestamp = short["data"]["expires_at"].as_str().unwrap().parse().unwrap();
        assert_eq!(expires, soon.succ().unwrap().start_of_day_utc());

        let until = (Timestamp::now() + Duration::from_hours(24 * 400)).date_utc();
        let body = json!({"document_expires_on": until.to_string()});
        let (status, done) = call(&app, "PUT", &uri, "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{done}");
        gate.require_verified(DEFAULT_TENANT, alice(), Activity::Sell).await.unwrap();
        // Mỗi lần ghi mục là một event audit, chỉ có tên mục, không có giá trị.
        let sql =
            "SELECT payload FROM compliance_events WHERE name = 'compliance.kyc_details_recorded'";
        let rows: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        assert_eq!(rows.len(), 2);
        let (payload,) = rows[0].clone();
        assert!(payload.contains("document_country") && !payload.contains("\"US\""), "{payload}");
    })
    .await
    .unwrap();
}
