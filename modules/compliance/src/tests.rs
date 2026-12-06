//! Test của module `compliance` qua REST và trait công bố (cả SQLite và Postgres): định danh qua nhà
//! cung cấp giả (callback có chữ ký → job → `verified`), trùng giấy tờ phải duyệt tay, duyệt chỉ bởi
//! người đăng nhập, cổng KYC theo quy tắc có ngày hiệu lực, văn bản có phiên bản + chấp nhận lại, sổ
//! đồng ý (rút ở khoá rộng hơn thắng), nhập quy tắc chỉ thêm.

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::identity::IdentityVerifier;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeIdentityVerifier, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{
    AcceptanceGate, Activity, ComplianceRules, ConsentEvidence, ConsentKey, ConsentLedger,
    ConsentSubject, KycGate, Subject,
};

const ALL: &[&str] = &[
    "compliance.kyc.read",
    "compliance.kyc.submit",
    "compliance.kyc.review",
    "compliance.documents.read",
    "compliance.documents.manage",
    "compliance.policies.manage",
    "compliance.rules.read",
];

pub(crate) async fn app(test: &TestDatabase) -> (TestApp, Arc<FakeIdentityVerifier>) {
    let verifier = Arc::new(FakeIdentityVerifier::new());
    let app = TestApp::builder(test)
        .user("admin", 1, ALL)
        .user("alice", 2, &[])
        .user("bob", 3, &[])
        .user("staff", 5, &["compliance.rules.read", "compliance.rules.manage"])
        .user("settings", 6, &["kernel.settings.manage"])
        .principal(
            "robot",
            Principal::new(Uuid::from_u128(4), ALL.iter().map(|name| (*name).to_owned()))
                .via_api_key(Uuid::from_u128(40)),
        )
        .provide::<dyn IdentityVerifier>(verifier.clone())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    (app, verifier)
}

pub(crate) async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/compliance{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

pub(crate) async fn run_jobs(app: &TestApp) {
    // Đủ chỗ cho mọi lịch của module chạy trong một lượt.
    app.modules().worker(8).unwrap().blocked_delay(Duration::ZERO).run_once().await.unwrap();
}

/// Mở hồ sơ của `who`, bắt đầu lượt xác thực; trả (id hồ sơ, mã ở nhà cung cấp).
pub(crate) async fn start(app: &TestApp, who: &str) -> (String, String) {
    let (status, opened) = call(app, "POST", "/me/kyc", who, Some(json!({}))).await;
    assert!(status.is_success(), "{opened}");
    let (status, session) =
        call(app, "POST", "/me/kyc/sessions", who, Some(json!({"method": "vneid"}))).await;
    assert!(status.is_success(), "{session}");
    assert_eq!(session["data"]["kind"], "redirect");
    let attempt: Uuid = session["data"]["attempt_id"].as_str().unwrap().parse().unwrap();
    (
        session["data"]["profile_id"].as_str().unwrap().to_owned(),
        FakeIdentityVerifier::reference(attempt),
    )
}

pub(crate) async fn callback(app: &TestApp, reference: &str) -> StatusCode {
    let (headers, body) = FakeIdentityVerifier::callback(reference);
    let mut request = app.post("/api/v1/compliance/kyc/callbacks/fake").bytes(body);
    for (name, value) in &headers {
        request = request.header(name, value);
    }
    request.header("content-type", "application/json").send().await.unwrap().status_code()
}

#[tokio::test]
async fn dinh_danh_qua_nha_cung_cap_roi_cong_kyc_mo() {
    TestDatabase::run(async |test| {
        let (app, verifier) = app(test).await;
        let gate = app.api::<dyn KycGate>().unwrap();
        let alice = Subject::User(Uuid::from_u128(2));
        // Quy tắc `kyc.required_activities` (Luật TMĐT 122/2025, từ 01/7/2026): bán hàng cần định danh.
        let error =
            gate.require_verified(DEFAULT_TENANT, alice.clone(), Activity::Sell).await.unwrap_err();
        assert_eq!(error.code(), "compliance.kyc_required");

        let (_, reference) = start(&app, "alice").await;
        // Chữ ký sai: từ chối, không lưu gì.
        let bad = app
            .post("/api/v1/compliance/kyc/callbacks/fake")
            .header("x-fake-signature", "nope")
            .header("content-type", "application/json")
            .bytes(json!({"reference": reference}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status_code(), StatusCode::UNAUTHORIZED);

        verifier.complete(&reference, true, "NGUYEN VAN A", "001099012345");
        assert_eq!(callback(&app, &reference).await, StatusCode::NO_CONTENT);
        // Gọi lại callback: vô hại.
        assert_eq!(callback(&app, &reference).await, StatusCode::NO_CONTENT);
        run_jobs(&app).await;

        let (status, mine) = call(&app, "GET", "/me/kyc", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{mine}");
        assert_eq!(mine["data"]["status"], "verified");
        let profile = &mine["data"]["profile"];
        assert_eq!(profile["verified_name"], "NGUYEN VAN A");
        // Chỉ lưu 4 số cuối, không lưu số đầy đủ.
        assert!(!mine.to_string().contains("001099012345"), "{mine}");
        assert!(profile["expires_at"].is_string());
        gate.require_verified(DEFAULT_TENANT, alice, Activity::Sell).await.unwrap();

        // Bob dùng cùng giấy tờ: không tự xác thực, chờ duyệt tay.
        let (bob_profile, bob_ref) = start(&app, "bob").await;
        verifier.complete(&bob_ref, true, "NGUYEN VAN A", "001099012345");
        assert_eq!(callback(&app, &bob_ref).await, StatusCode::NO_CONTENT);
        run_jobs(&app).await;
        let (_, bob) =
            call(&app, "GET", &format!("/kyc/profiles/{bob_profile}"), "admin", None).await;
        assert_eq!(bob["data"]["status"], "pending", "{bob}");
        assert_eq!(bob["data"]["reason_code"], "duplicate_document");

        // Duyệt cần người đăng nhập, API key không được.
        let (status, denied) =
            call(&app, "POST", &format!("/kyc/profiles/{bob_profile}/approve"), "robot", None)
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(denied["code"], "compliance.session_required");
        let (status, _) =
            call(&app, "POST", &format!("/kyc/profiles/{bob_profile}/approve"), "alice", None)
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let body = json!({"reason_code": "duplicate_document"});
        let (status, rejected) =
            call(&app, "POST", &format!("/kyc/profiles/{bob_profile}/reject"), "admin", Some(body))
                .await;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        assert_eq!(rejected["data"]["status"], "rejected");

        let (status, page) =
            call(&app, "GET", "/kyc/profiles?status=verified", "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_vien_dinh_danh_to_chuc_qua_dang_ky_kinh_doanh() {
    TestDatabase::run(async |test| {
        let (app, verifier) = app(test).await;
        // Hồ sơ của người bán là tổ chức (nút gốc), nhân viên có `compliance.kyc.submit` mở và nộp.
        let body = json!({"party_type": "organization"});
        let (status, opened) = call(&app, "POST", "/kyc/profiles", "admin", Some(body)).await;
        assert!(status.is_success(), "{opened}");
        let profile = opened["data"]["id"].as_str().unwrap().to_owned();
        let body = json!({"method": "business_registry", "return_url": "https://shop.example/kyc"});
        let uri = format!("/kyc/profiles/{profile}/sessions");
        // L-11: địa chỉ quay về chưa khai là của khách thì 422 (không phải open redirect), kể cả tên miền "giống".
        for url in
            ["https://shop.example/kyc", "https://shop.example.evil.example/kyc", "javascript:x"]
        {
            let body = json!({"method": "business_registry", "return_url": url});
            let (status, refused) = call(&app, "POST", &uri, "admin", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{url}: {refused}");
            assert_eq!(refused["errors"][0]["field"], "return_url", "{refused}");
        }
        let setting = |value: &str| {
            app.request(Method::PUT, "/api/v1/kernel/settings/compliance.kyc.return_origins")
                .token("settings")
                .json(json!({"value": value}))
        };
        let answer = setting("https://shop.example/kyc").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "an origin has no path");
        let answer = setting("https://shop.example, http://localhost:3000").send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.json());
        let (status, session) = call(&app, "POST", &uri, "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{session}");
        assert_eq!(session["data"]["profile_id"], profile.as_str());
        let attempt: Uuid = session["data"]["attempt_id"].as_str().unwrap().parse().unwrap();
        // Người không có quyền nộp: 403.
        let (status, _) = call(&app, "POST", &uri, "alice", Some(json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let reference = FakeIdentityVerifier::reference(attempt);
        verifier.complete(&reference, true, "CONG TY TNHH AN", "0101234567");
        assert_eq!(callback(&app, &reference).await, StatusCode::NO_CONTENT);
        run_jobs(&app).await;
        let (_, read) = call(&app, "GET", &format!("/kyc/profiles/{profile}"), "admin", None).await;
        assert_eq!(read["data"]["verified_name"], "CONG TY TNHH AN", "{read}");
    })
    .await
    .unwrap();
}

/// Rà pháp lý vòng 1: căn cứ mới là phiên bản quy tắc mới có ngày hiệu lực,
/// phiên bản cũ vẫn áp cho thời điểm trước — ranh giới 00:00 ngày 01/7/2026 giờ Việt Nam.
#[tokio::test]
async fn quy_tac_ra_phap_ly_vong_1_theo_ngay_hieu_luc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let rules = app.api::<dyn ComplianceRules>().unwrap();
        let before = Timestamp::from_utc(2026, 6, 30, 16, 59, 0).unwrap();
        let after = Timestamp::from_utc(2026, 6, 30, 17, 0, 0).unwrap();
        // Danh sách kiểm Bộ Công Thương: bản 5 (thêm mục NĐ 248/2026 Điều 4, 8, 12, 15–16, 22 khoản 3 theo bản
        // Công báo) thay bản 2–4 cùng ngày hiệu lực; khoá cùng ngày thì chọn phiên bản lớn nhất. `cases.deadlines` bản 3
        // (rà vòng 2) thêm luồng thông báo – phản đối quyền tác giả, giữ căn cứ của bản 2.
        for (key, version) in
            [("moit.checklist.sales", 5), ("moit.checklist.platform", 5), ("cases.deadlines", 3)]
        {
            let old = rules.effective(DEFAULT_TENANT, key, before).await.unwrap().unwrap();
            assert_eq!(old.version, 1, "{key}");
            let new = rules.effective(DEFAULT_TENANT, key, after).await.unwrap().unwrap();
            assert_eq!(new.version, version, "{key}");
            assert!(new.legal_basis.contains("248/2026"), "{key}: {}", new.legal_basis);
            assert!(new.needs_legal_review, "{key}");
        }
        let checklist =
            rules.effective(DEFAULT_TENANT, "moit.checklist.sales", after).await.unwrap().unwrap();
        let items = checklist.body["items"].as_array().unwrap();
        // Mục mới của NĐ 248/2026 có từ 00:00 ngày 01/7/2026 giờ Việt Nam, bản cũ không có.
        let keys = |items: &[serde_json::Value]| -> Vec<String> {
            items.iter().map(|item| item["key"].as_str().unwrap().to_owned()).collect()
        };
        let old_items = rules
            .effective(DEFAULT_TENANT, "moit.checklist.platform", before)
            .await
            .unwrap()
            .unwrap();
        let new_items = rules
            .effective(DEFAULT_TENANT, "moit.checklist.platform", after)
            .await
            .unwrap()
            .unwrap();
        for key in [
            "disclosure.display_ranking",
            "disclosure.loyalty_points",
            "report.annual",
            "report.monthly_large_platform",
            "moit.transition_period",
        ] {
            assert!(!keys(old_items.body["items"].as_array().unwrap()).contains(&key.to_owned()));
            assert!(keys(new_items.body["items"].as_array().unwrap()).contains(&key.to_owned()));
        }
        assert!(new_items.body["transition_note"].as_str().unwrap().contains("30/6/2027"));
        assert!(
            items
                .iter()
                .all(|item| !item["legal_basis"].as_str().unwrap().contains("52/2013/NĐ-CP về"))
        );
        // Bản 4: câu chú thích "bán trước khi được xác nhận" dẫn NĐ 248/2026 Điều 23, 25 (bản Công báo), không còn
        // dựa vào NĐ 52/2013 hay câu "chưa thấy điều cấm".
        for kind in ["sales", "platform"] {
            let key = format!("moit.checklist.{kind}");
            let rule = rules.effective(DEFAULT_TENANT, &key, after).await.unwrap().unwrap();
            let note = rule.body["sell_before_done_note"].as_str().unwrap();
            assert!(note.contains("Điều 23 khoản 1") && note.contains("Điều 25 khoản 1"), "{note}");
            assert!(
                note.contains("Công báo số 407") && !note.contains("chưa thấy điều cấm"),
                "{note}"
            );
            assert_eq!(rule.body["sell_before_done"], "label", "{key}");
            assert!(rule.body["items"].as_array().unwrap().iter().all(|item| {
                !item["legal_basis"].as_str().unwrap().contains("theo bản phổ biến")
            }));
        }
        let requests = rules
            .effective(DEFAULT_TENANT, "privacy.subject_requests", after)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(requests.version, 3);
        assert!(requests.legal_basis.contains("356/2025"));
        // Hạn trả lời giữ 72 giờ (chặt hơn nghị định); hạn thực hiện tính theo ngày thường (LG-4b).
        assert_eq!(requests.body["respond_within_hours"]["erasure"], 72);
        assert_eq!(requests.body["fulfil_within_days"]["erasure"], 20);
        assert_eq!(requests.body["fulfil_unit"], "days");
        // Định danh người bán: mục NĐ 248/2026 Điều 18 từ 00:00 ngày 01/01/2027 giờ Việt Nam (LG-3c).
        let kyc = |at| rules.effective(DEFAULT_TENANT, "kyc.required_activities", at);
        let end_2026 = Timestamp::from_utc(2026, 12, 31, 16, 59, 0).unwrap();
        let new_year = Timestamp::from_utc(2026, 12, 31, 17, 0, 0).unwrap();
        assert_eq!(kyc(end_2026).await.unwrap().unwrap().version, 1);
        let v2 = kyc(new_year).await.unwrap().unwrap();
        assert_eq!(v2.version, 2);
        assert!(v2.legal_basis.contains("248/2026"));
        assert_eq!(v2.body["seller_details"]["individual"], json!(["birth_date"]));
        assert_eq!(v2.body["passport_min_valid_months"], 6);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quy_tac_theo_ngay_hieu_luc_va_nhap_chi_them() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let rules = app.api::<dyn ComplianceRules>().unwrap();
        let before = Timestamp::from_utc(2026, 6, 30, 16, 59, 0).unwrap();
        let after = Timestamp::from_utc(2026, 6, 30, 17, 0, 0).unwrap();
        assert!(
            rules
                .effective(DEFAULT_TENANT, "kyc.required_activities", before)
                .await
                .unwrap()
                .is_none()
        );
        let rule = rules
            .effective(DEFAULT_TENANT, "kyc.required_activities", after)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rule.body["sell"], true);
        assert!(rule.legal_basis.contains("122/2025"));
        assert!(rule.needs_legal_review);

        // Nhập cần `compliance.rules.manage` (nhân sự nền tảng); bản đã có giữ nguyên.
        let pack = json!({"pack": {"jurisdiction": "vn", "rules": [{
            "key": "kyc.required_activities", "version": 3,
            "effective_from": "2030-01-01T00:00:00Z", "effective_to": null,
            "body": {"sell": false}, "legal_basis": "Ví dụ — cần đối chiếu văn bản gốc."
        }]}});
        let (status, _) = call(&app, "POST", "/rules", "admin", Some(pack.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, imported) = call(&app, "POST", "/rules", "staff", Some(pack.clone())).await;
        assert_eq!(status, StatusCode::OK, "{imported}");
        assert_eq!(imported["data"]["imported"], 1);
        let (_, again) = call(&app, "POST", "/rules", "staff", Some(pack)).await;
        assert_eq!(again["data"]["imported"], 0);
        let later = Timestamp::from_utc(2030, 1, 2, 0, 0, 0).unwrap();
        let rule = rules
            .effective(DEFAULT_TENANT, "kyc.required_activities", later)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rule.version, 3);
        // Từ 2030 bán hàng không cần định danh nữa (theo gói vừa nhập).
        assert_eq!(rule.body["sell"], false);
        let (status, listed) = call(&app, "GET", "/rules", "staff", None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert!(listed["data"].as_array().unwrap().iter().any(|rule| rule["version"] == 3));
        // `as_of`: mỗi khoá chỉ còn bản có hiệu lực lúc đó.
        let uri = "/rules?key=kyc.required_activities&jurisdiction=vn&as_of=2030-01-02T00:00:00Z";
        let (status, at) = call(&app, "GET", uri, "staff", None).await;
        assert_eq!(status, StatusCode::OK, "{at}");
        let versions: Vec<i64> =
            at["data"].as_array().unwrap().iter().map(|r| r["version"].as_i64().unwrap()).collect();
        assert_eq!(versions, [3]);
        let uri = "/rules?key=kyc.required_activities&as_of=2029-12-31T00:00:00Z";
        let (_, before) = call(&app, "GET", uri, "staff", None).await;
        assert!(before["data"].as_array().unwrap().iter().all(|rule| rule["version"] != 3));
        let (_, all) = call(&app, "GET", "/rules?as_of=2030-01-02T00:00:00Z", "staff", None).await;
        let mut keys: Vec<(String, String)> = all["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["jurisdiction"].to_string(), r["key"].to_string()))
            .collect();
        let count = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), count, "one version per rule: {all}");
        let (status, problem) = call(&app, "GET", "/rules?as_of=yesterday", "staff", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");

        let bad = json!({"pack": {"jurisdiction": "vn", "rules": [{
            "key": "x", "version": 0, "effective_from": "2030-01-01T00:00:00Z",
            "body": {}, "legal_basis": ""
        }]}});
        let (status, problem) = call(&app, "POST", "/rules", "staff", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn van_ban_co_phien_ban_va_phai_chap_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let gate = app.api::<dyn AcceptanceGate>().unwrap();
        let alice = Subject::User(Uuid::from_u128(2));
        // Chưa có văn bản: không chặn.
        gate.require_accepted(DEFAULT_TENANT, alice.clone(), "terms_of_use").await.unwrap();

        let body = json!({"kind": "terms_of_use", "title": "Điều khoản sử dụng"});
        let (status, doc) = call(&app, "POST", "/documents", "admin", Some(body.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{doc}");
        let id = doc["data"]["id"].as_str().unwrap().to_owned();
        let (status, again) = call(&app, "POST", "/documents", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(again["code"], "compliance.document_exists");
        let (status, _) = call(&app, "POST", "/documents", "alice", Some(json!({"kind": "privacy_policy", "title": "x"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let v1 = json!({"locale": "vi", "title": "Điều khoản", "body": "Bản 1"});
        let (status, first) = call(&app, "POST", &format!("/documents/{id}/versions"), "admin", Some(v1)).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        assert_eq!(first["data"]["version"], 1);
        assert!(!first["data"]["sha256"].as_str().unwrap().is_empty());
        // Bản dịch cùng số phiên bản; cùng ngôn ngữ lần nữa thì bị từ chối.
        let en = json!({"locale": "en", "title": "Terms", "body": "Version 1", "version": 1});
        let (status, _) = call(&app, "POST", &format!("/documents/{id}/versions"), "admin", Some(en.clone())).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, dup) = call(&app, "POST", &format!("/documents/{id}/versions"), "admin", Some(en)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{dup}");

        let error = gate.require_accepted(DEFAULT_TENANT, alice.clone(), "terms_of_use").await.unwrap_err();
        assert_eq!(error.code(), "compliance.acceptance_required");
        let (_, pending) = call(&app, "GET", "/me/pending-acceptances", "alice", None).await;
        assert_eq!(pending["data"].as_array().unwrap().len(), 1, "{pending}");
        let version_id = pending["data"][0]["version"]["id"].as_str().unwrap().to_owned();
        let (status, accepted) =
            call(&app, "POST", "/me/acceptances", "alice", Some(json!({"version_id": version_id}))).await;
        assert_eq!(status, StatusCode::OK, "{accepted}");
        // Chấp nhận lại: cùng bằng chứng.
        let (_, twice) = call(&app, "POST", "/me/acceptances", "alice", Some(json!({"version_id": version_id}))).await;
        assert_eq!(twice["data"]["id"], accepted["data"]["id"]);
        gate.require_accepted(DEFAULT_TENANT, alice.clone(), "terms_of_use").await.unwrap();

        // Bản 2 không bắt chấp nhận lại: vẫn qua. Bản 3 bắt chấp nhận lại: chặn.
        let v2 = json!({"locale": "vi", "title": "Điều khoản", "body": "Bản 2 (sửa lỗi chính tả)"});
        call(&app, "POST", &format!("/documents/{id}/versions"), "admin", Some(v2)).await;
        gate.require_accepted(DEFAULT_TENANT, alice.clone(), "terms_of_use").await.unwrap();
        let v3 = json!({"locale": "vi", "title": "Điều khoản", "body": "Bản 3", "requires_reacceptance": true});
        call(&app, "POST", &format!("/documents/{id}/versions"), "admin", Some(v3)).await;
        let error = gate.require_accepted(DEFAULT_TENANT, alice.clone(), "terms_of_use").await.unwrap_err();
        assert_eq!(error.code(), "compliance.acceptance_required");
        let accepted = gate.accept_current(DEFAULT_TENANT, alice.clone(), "terms_of_use", "api").await.unwrap();
        assert!(accepted.is_some());
        gate.require_accepted(DEFAULT_TENANT, alice, "terms_of_use").await.unwrap();

        // Trang công khai: bản hiện hành, không cần đăng nhập.
        let public = app.get("/api/v1/compliance/public/documents/terms_of_use?locale=vi").send().await.unwrap();
        assert_eq!(public.status_code(), StatusCode::OK);
        assert_eq!(public.json()["data"]["version"], 3);

        let (_, stats) = call(&app, "GET", &format!("/documents/{id}/acceptance-stats"), "admin", None).await;
        assert!(stats["data"].as_array().unwrap().iter().any(|row| row["version"] == 3 && row["accepted"] == 1), "{stats}");
        let (_, list) = call(&app, "GET", &format!("/documents/{id}/acceptances"), "admin", None).await;
        assert_eq!(list["data"].as_array().unwrap().len(), 2, "{list}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_dong_y_rut_o_khoa_rong_hon_thang() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let ledger = app.api::<dyn ConsentLedger>().unwrap();
        let who = ConsentSubject::Email("Khach@Example.com".to_owned());
        let email = ConsentKey::new("marketing".to_owned(), String::new(), "email".to_owned());
        let any = ConsentKey::new("marketing".to_owned(), String::new(), String::new());
        let evidence = ConsentEvidence {
            text: "Tôi đồng ý nhận tin khuyến mãi.".to_owned(),
            text_version: "1".to_owned(),
            source: "newsletter".to_owned(),
            ip_fingerprint: None,
        };
        assert!(!ledger.is_granted(DEFAULT_TENANT, &who, &email).await.unwrap());
        let granted = ledger.grant(DEFAULT_TENANT, who.clone(), any.clone(), evidence.clone(), "form:1").await.unwrap();
        assert_eq!(granted.state, "granted");
        assert_eq!(granted.subject_value.as_deref(), Some("khach@example.com"));
        // Đồng ý ở khoá rộng bao kênh email.
        assert!(ledger.is_granted(DEFAULT_TENANT, &who, &email).await.unwrap());
        // Gọi lại cùng `source_ref`: không ghi thêm.
        let again = ledger.grant(DEFAULT_TENANT, who.clone(), any.clone(), evidence.clone(), "form:1").await.unwrap();
        assert_eq!(again.granted_at, granted.granted_at);
        // Rút ở khoá rộng hơn thắng mọi đồng ý hẹp hơn trước đó.
        ledger.grant(DEFAULT_TENANT, who.clone(), email.clone(), evidence.clone(), "form:2").await.unwrap();
        ledger.withdraw(DEFAULT_TENANT, who.clone(), any.clone(), "unsubscribe", "link:1").await.unwrap();
        assert!(!ledger.is_granted(DEFAULT_TENANT, &who, &email).await.unwrap());
        assert!(!ledger.is_granted(DEFAULT_TENANT, &who, &any).await.unwrap());
        // Bản mới nhất thắng cả khi rút ở khoá hẹp hơn: đồng ý chung rồi rút riêng kênh email thì không gửi email.
        ledger.grant(DEFAULT_TENANT, who.clone(), any.clone(), evidence.clone(), "form:3").await.unwrap();
        assert!(ledger.is_granted(DEFAULT_TENANT, &who, &email).await.unwrap());
        ledger.withdraw(DEFAULT_TENANT, who.clone(), email.clone(), "unsubscribe", "link:2").await.unwrap();
        assert!(!ledger.is_granted(DEFAULT_TENANT, &who, &email).await.unwrap());
        assert!(ledger.is_granted(DEFAULT_TENANT, &who, &any).await.unwrap());
        // Đồng ý lại ở khoá hẹp sau đó: có hiệu lực lại.
        ledger.grant(DEFAULT_TENANT, who.clone(), email.clone(), evidence.clone(), "form:4").await.unwrap();
        assert!(ledger.is_granted(DEFAULT_TENANT, &who, &email).await.unwrap());
        // Hỏi cả lô: cùng câu trả lời với từng người, đúng thứ tự (kể cả người lặp, người chưa có gì, loại khác).
        let withdrawn = ConsentSubject::Email("rut@example.com".to_owned());
        ledger.grant(DEFAULT_TENANT, withdrawn.clone(), any.clone(), evidence.clone(), "form:5").await.unwrap();
        ledger.withdraw(DEFAULT_TENANT, withdrawn.clone(), email.clone(), "unsubscribe", "link:3").await.unwrap();
        let nobody = ConsentSubject::Phone("+84912345678".to_owned());
        let batch = [who.clone(), withdrawn, nobody, who.clone()];
        assert_eq!(ledger.granted_many(DEFAULT_TENANT, &batch, &email).await.unwrap(), [true, false, false, true]);

        // Qua REST: cho đồng ý cần câu đã hiển thị; rút thì không.
        let (status, problem) =
            call(&app, "PUT", "/me/consents", "alice", Some(json!({"purpose": "marketing", "granted": true}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        // Bằng chứng giữ mãi: câu quá dài bị từ chối, báo mọi trường một lần.
        let long = json!({"purpose": "marketing", "granted": true, "text": "x".repeat(5001), "text_version": "v".repeat(101)});
        let (status, problem) = call(&app, "PUT", "/me/consents", "alice", Some(long)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");
        let body = json!({"purpose": "marketing", "channel": "email", "granted": true, "text": "Đồng ý", "text_version": "1"});
        let (status, mine) = call(&app, "PUT", "/me/consents", "alice", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{mine}");
        assert_eq!(mine["data"]["state"], "granted");
        let body = json!({"purpose": "marketing", "channel": "email", "granted": false});
        let (_, mine) = call(&app, "PUT", "/me/consents", "alice", Some(body)).await;
        assert_eq!(mine["data"]["state"], "withdrawn");
        let (_, list) = call(&app, "GET", "/me/consents", "alice", None).await;
        assert_eq!(list["data"].as_array().unwrap().len(), 1, "{list}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chinh_sach_cua_khach() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (status, set) = call(
            &app,
            "PUT",
            "/policies/posting.comments",
            "admin",
            Some(json!({"value": "phone"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let (status, _) =
            call(&app, "PUT", "/policies/posting.comments", "admin", Some(json!({"value": "x"})))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, unknown) =
            call(&app, "PUT", "/policies/nope", "admin", Some(json!({"value": 1}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(unknown["code"], "compliance.policy_unknown");
        let (_, list) = call(&app, "GET", "/policies", "admin", None).await;
        assert_eq!(list["data"][0]["value"], "phone");
        let (status, _) = call(&app, "GET", "/policies", "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Module `auth` giả cho test: chỉ đăng ký bộ tra tên tài khoản `auth.user`.
struct FakeAuth;

struct FakeNames;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::resource::ResourceResolver for FakeNames {
    async fn resolve(
        &self,
        _tenant: &autoxide_kernel::tenancy::TenantContext,
        id: &str,
    ) -> Result<Option<autoxide_kernel::unstable::resource::Resource>, autoxide_kernel::error::Error>
    {
        Ok((id == Uuid::from_u128(2).to_string())
            .then(|| autoxide_kernel::unstable::resource::Resource::new("Alice Nguyen")))
    }
}

impl autoxide_kernel::module::Module for FakeAuth {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.resource_type("auth.user", Arc::new(FakeNames))
    }
}

#[tokio::test]
async fn ho_so_kyc_kem_ten_chu_the_co_thieu_giay_to_va_ghi_chu_duyet() {
    TestDatabase::run(async |test| {
        let verifier = Arc::new(FakeIdentityVerifier::new());
        let app = TestApp::builder(test)
            .user("admin", 1, ALL)
            .user("alice", 2, &[])
            .provide::<dyn IdentityVerifier>(verifier)
            .module(FakeAuth)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, opened) = call(&app, "POST", "/me/kyc", "alice", Some(json!({}))).await;
        assert!(status.is_success(), "{opened}");

        let (status, page) = call(&app, "GET", "/kyc/profiles?status=draft", "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let profile = &page["data"][0];
        assert_eq!(profile["subject_kind"], "user");
        assert_eq!(profile["subject_name"], "Alice Nguyen");
        assert_eq!(profile["missing_documents"], true);
        assert_eq!(profile["review_note"], Value::Null);
        let id = profile["id"].as_str().unwrap().to_owned();
        let (_, one) = call(&app, "GET", &format!("/kyc/profiles/{id}"), "admin", None).await;
        assert_eq!(one["data"]["subject_name"], "Alice Nguyen");

        // Sai cả mã lẫn ghi chú: báo một lần.
        let long = "x".repeat(1001);
        let body = json!({"reason_code": "", "note": long});
        let uri = format!("/kyc/profiles/{id}/reject");
        let (status, problem) = call(&app, "POST", &uri, "admin", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2);

        let body = json!({"reason_code": "document_unreadable",
                          "note": "The photo of the ID card is blurred; send a sharper one."});
        let (status, rejected) = call(&app, "POST", &uri, "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        assert_eq!(rejected["data"]["status"], "rejected");
        assert_eq!(rejected["data"]["missing_documents"], false);
        assert_eq!(
            rejected["data"]["review_note"],
            "The photo of the ID card is blurred; send a sharper one."
        );
        // Người được duyệt đọc được ghi chú.
        let (_, mine) = call(&app, "GET", "/me/kyc", "alice", None).await;
        assert_eq!(mine["data"]["profile"]["review_note"], rejected["data"]["review_note"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_callback_cung_luot_chi_phat_mot_event() {
    TestDatabase::run(async |test| {
        let (app, verifier) = app(test).await;
        let (_, reference) = start(&app, "alice").await;
        verifier.complete(&reference, true, "NGUYEN VAN A", "001099012345");
        // Nhà cung cấp gọi callback hai lần (gửi lại khi chưa nhận được trả lời), hai job xử lý chạy
        // cùng lúc. Postgres từng cho cả hai cùng thấy lượt `pending` và cùng phát
        // `compliance.kyc_verified`.
        let (first, second) = tokio::join!(callback(&app, &reference), callback(&app, &reference));
        assert_eq!((first, second), (StatusCode::NO_CONTENT, StatusCode::NO_CONTENT));
        // Mỗi callback một job; worker chạy hai job cùng lúc.
        run_jobs(&app).await;
        let sql = "SELECT name FROM compliance_events WHERE name = 'compliance.kyc_verified'";
        let rows: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        assert_eq!(rows.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ket_qua_muon_cua_luot_cu_khong_xac_thuc_lai_ho_so_da_thu_hoi() {
    TestDatabase::run(async |test| {
        let (app, verifier) = app(test).await;
        let (profile, reference) = start(&app, "alice").await;
        // Người duyệt xác thực tay khi lượt ở nhà cung cấp còn chờ, rồi thu hồi.
        let (status, approved) =
            call(&app, "POST", &format!("/kyc/profiles/{profile}/approve"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let body = json!({"reason_code": "forged_document"});
        let (status, revoked) =
            call(&app, "POST", &format!("/kyc/profiles/{profile}/revoke"), "admin", Some(body))
                .await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        // Kết quả của lượt cũ về muộn: trước đây xác thực lại hồ sơ vừa bị thu hồi (cả hai DB).
        verifier.complete(&reference, true, "NGUYEN VAN A", "001099012345");
        assert_eq!(callback(&app, &reference).await, StatusCode::NO_CONTENT);
        run_jobs(&app).await;
        let (_, found) =
            call(&app, "GET", &format!("/kyc/profiles/{profile}"), "admin", None).await;
        assert_eq!(found["data"]["status"], "revoked", "{found}");

        // Lượt cũ khi đã mở lượt mới: kết quả của lượt cũ không quyết hồ sơ.
        let (_, old) = start(&app, "bob").await;
        let (bob, _) = start(&app, "bob").await;
        verifier.complete(&old, true, "TRAN VAN B", "001099054321");
        assert_eq!(callback(&app, &old).await, StatusCode::NO_CONTENT);
        run_jobs(&app).await;
        let (_, found) = call(&app, "GET", &format!("/kyc/profiles/{bob}"), "admin", None).await;
        assert_eq!(found["data"]["status"], "pending", "{found}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_ho_so_cung_giay_to_xac_thuc_cung_luc_chi_mot_ho_so_verified() {
    TestDatabase::run(async |test| {
        let (app, verifier) = app(test).await;
        for (pair, document) in
            [(["alice", "bob"], "001099012345"), (["admin", "staff"], "001099067890")]
        {
            let mut references = Vec::new();
            let mut profiles = Vec::new();
            for who in pair {
                let (profile, reference) = start(&app, who).await;
                verifier.complete(&reference, true, "NGUYEN VAN A", document);
                profiles.push(profile);
                references.push(reference);
            }
            // Hai callback, hai job chạy cùng lúc. Trước đây mỗi bên khoá hồ sơ của mình, cùng thấy
            // "chưa ai dùng giấy tờ này" và cùng `verified`.
            let (one, two) =
                tokio::join!(callback(&app, &references[0]), callback(&app, &references[1]));
            assert_eq!((one, two), (StatusCode::NO_CONTENT, StatusCode::NO_CONTENT));
            run_jobs(&app).await;
            let mut statuses = Vec::new();
            for profile in &profiles {
                let (_, found) =
                    call(&app, "GET", &format!("/kyc/profiles/{profile}"), "admin", None).await;
                statuses.push((
                    found["data"]["status"].as_str().unwrap().to_owned(),
                    found["data"]["reason_code"].as_str().map(str::to_owned),
                ));
            }
            statuses.sort();
            assert_eq!(
                statuses,
                vec![
                    ("pending".to_owned(), Some("duplicate_document".to_owned())),
                    ("verified".to_owned(), None),
                ]
            );
        }
    })
    .await
    .unwrap();
}

/// Bảo mật: callback có chữ ký đúng mang mã `sandbox:…` ở khách THẬT (vd lượt có mã giả còn sót lại) không được
/// biến hồ sơ thành `verified` — lớp bọc sandbox của kernel chỉ trả kết quả giả cho khách sandbox, còn ở đây việc
/// hỏi kết quả đi tới nhà cung cấp (chưa có kết quả → hồ sơ vẫn chờ). Trước bản vá, hồ sơ được xác thực bằng
/// tên "Sandbox".
#[tokio::test]
async fn ma_sandbox_o_khach_that_khong_xac_thuc_ho_so() {
    use crate::entity::kyc_attempt::Model as Attempt;
    TestDatabase::run(async |test| {
        let (app, _verifier) = app(test).await;
        let (profile, reference) = start(&app, "alice").await;
        let forged = reference.replacen("fake_kyc_", "sandbox:", 1);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .update::<Attempt>()
            .set(Attempt::PROVIDER_REFERENCE, forged.clone())
            .filter(Attempt::PROVIDER_REFERENCE.eq(reference))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        assert_eq!(callback(&app, &forged).await, StatusCode::NO_CONTENT);
        run_jobs(&app).await;
        let (status, read) =
            call(&app, "GET", &format!("/kyc/profiles/{profile}"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_eq!(read["data"]["status"], "pending", "{read}");
        assert_ne!(read["data"]["verified_name"], "Sandbox", "{read}");
        let gate = app.api::<dyn KycGate>().unwrap();
        let alice = Subject::User(Uuid::from_u128(2));
        let refused =
            gate.require_verified(DEFAULT_TENANT, alice, Activity::Sell).await.unwrap_err();
        assert_eq!(refused.code(), "compliance.kyc_required");
    })
    .await
    .unwrap();
}

/// Sandbox: lượt định danh giả tự hoàn tất. Không nhà cung cấp thật nào gửi callback ký cho lượt `sandbox:…`, nên
/// trước đây hồ sơ đứng `pending` mãi; nay `start` ghi một callback giả và xếp job xử lý, job hỏi `fetch` (lớp bọc
/// sandbox trả kết quả giả) và hồ sơ thành `verified`. Nhà cung cấp thật không bị gọi lần nào.
#[tokio::test]
async fn sandbox_tu_hoan_tat_luot_dinh_danh_gia() {
    TestDatabase::run(async |test| {
        let verifier = Arc::new(FakeIdentityVerifier::new());
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "owner", 1, &["kernel.sandboxes.manage"])
            .provide::<dyn IdentityVerifier>(verifier.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let path = format!("/api/v1/kernel/tenants/{}/sandboxes", acme.id());
        let created = app
            .request(Method::POST, &path)
            .token("owner")
            .json(json!({"name": "Try"}))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{:?}", created.json());
        let id: Uuid = created.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        run_jobs(&app).await;
        let sandbox = autoxide_kernel::tenancy::TenantId::from_uuid(id);
        assert!(app.registry().tenant(sandbox).await.unwrap().is_sandbox());

        let gate = app.api::<dyn KycGate>().unwrap();
        let subject = Subject::User(Uuid::from_u128(9));
        let party = autoxide_kernel::unstable::identity::PartyType::Individual;
        let session = gate.start(sandbox, subject.clone(), party, None).await.unwrap();
        assert_eq!(session.kind, "pending");
        assert_eq!(gate.status(sandbox, subject.clone()).await.unwrap().status, "pending");
        run_jobs(&app).await;
        let status = gate.status(sandbox, subject).await.unwrap();
        assert_eq!(status.status, "verified", "{status:?}");
        assert!(verifier.started.lock().unwrap().is_empty(), "the real provider was started");
        assert!(verifier.fetched.lock().unwrap().is_empty(), "the real provider was asked");

        // Khách thật: lượt vẫn chờ callback của nhà cung cấp, không có job giả.
        let real = Subject::User(Uuid::from_u128(10));
        let session = gate.start(acme.id(), real.clone(), party, None).await.unwrap();
        run_jobs(&app).await;
        assert_ne!(gate.status(acme.id(), real).await.unwrap().status, "verified", "{session:?}");
    })
    .await
    .unwrap();
}
