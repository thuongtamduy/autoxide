//! Callback của nhà cung cấp định danh (KYC): `verify_signed_callback` là hàm bắt buộc, không có đường nào nhận
//! callback mà không kiểm chữ ký. Chạy cho mọi bên cài trait trong repo: bản giả của testkit và lớp bọc sandbox
//! của kernel (thứ module nhận được qua `context.require`). Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Headers;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::identity::{
    IdentityVerifier, OutcomeStatus, PartyType, VerificationMethod, VerificationOutcome,
    VerificationRequest, VerificationSession, verification_disabled,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeIdentityVerifier, TestApp, TestDatabase};

// Chữ ký đúng thì nhận; sai chữ ký, thiếu chữ ký, chữ ký của thân khác, hay header chữ ký đầu không đọc được (dù bản
// trùng phía sau đúng) đều bị từ chối với `identity_callback_invalid`.
async fn kiem_callback(verifier: &dyn IdentityVerifier, tenant: TenantId) {
    let (pairs, body) = FakeIdentityVerifier::callback("ref-42");
    let good = Headers::from_pairs(pairs.clone());
    let found = verifier.verify_signed_callback(tenant, &good, &body).await.unwrap();
    assert_eq!(found.provider_reference, "ref-42");
    assert_eq!(found.status, OutcomeStatus::Pending);

    let (name, signature) = pairs[0].clone();
    let forged = Headers::from_pairs([(name.clone(), "0".repeat(signature.len()))]);
    let missing = Headers::from_pairs([("content-type", "application/json")]);
    let (_, other_body) = FakeIdentityVerifier::callback("ref-other");
    let unreadable = {
        let mut map = axum::http::HeaderMap::new();
        map.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            axum::http::HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        map.append(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            axum::http::HeaderValue::from_str(&signature).unwrap(),
        );
        let request = axum::http::Request::builder().body(()).unwrap();
        let (mut parts, ()) = request.into_parts();
        parts.headers = map;
        use axum::extract::FromRequestParts as _;
        Headers::from_request_parts(&mut parts, &()).await.unwrap()
    };
    let cases: [(&str, &Headers, &[u8]); 4] = [
        ("sai chữ ký", &forged, &body),
        ("thiếu chữ ký", &missing, &body),
        ("chữ ký của thân khác", &good, &other_body),
        ("header chữ ký đầu không đọc được", &unreadable, &body),
    ];
    for (case, headers, body) in cases {
        let refused = verifier.verify_signed_callback(tenant, headers, body).await.unwrap_err();
        assert_eq!(refused.code(), "identity_callback_invalid", "{case}");
    }
}

/// Bộ nối nhà cung cấp ký kèm khách: trả mã lượt là khách nó nhận được, để test thấy lớp bọc chuyển đúng khách.
struct EchoTenant;

#[async_trait::async_trait]
impl IdentityVerifier for EchoTenant {
    fn provider(&self) -> &'static str {
        "echo"
    }
    fn methods(&self) -> Vec<VerificationMethod> {
        Vec::new()
    }
    async fn start(&self, _: VerificationRequest) -> Result<VerificationSession, Error> {
        Err(verification_disabled())
    }
    async fn fetch(&self, _: TenantId, _: &str) -> Result<VerificationOutcome, Error> {
        Err(verification_disabled())
    }
    async fn verify_signed_callback(
        &self,
        tenant: TenantId,
        _: &Headers,
        _: &[u8],
    ) -> Result<VerificationOutcome, Error> {
        Ok(VerificationOutcome::new(tenant.to_string(), OutcomeStatus::Pending))
    }
}

/// Lớp bọc sandbox của kernel chuyển nguyên khách nhận callback xuống bộ nối: bộ nối nào ràng chữ ký với khách
/// thì kiểm đúng khách đó.
#[tokio::test]
async fn lop_boc_chuyen_dung_khach_cho_bo_noi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .provide::<dyn IdentityVerifier>(Arc::new(EchoTenant))
            .tenant("acme")
            .build()
            .await
            .unwrap();
        let guarded = app.api::<dyn IdentityVerifier>().unwrap();
        let acme = app.tenant("acme").await.unwrap().id();
        let found = guarded.verify_signed_callback(acme, &Headers::new(), b"{}").await.unwrap();
        assert_eq!(found.provider_reference, acme.to_string());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn callback_kiem_chu_ky_o_moi_ben_cai() {
    TestDatabase::run(async |test| {
        let fake = Arc::new(FakeIdentityVerifier::new());
        let tenant = TenantId::from_uuid(uuid::Uuid::now_v7());
        kiem_callback(fake.as_ref(), tenant).await;

        // Qua `TestApp::provide` (tức `context.provide`), kernel bọc hợp đồng đối tác bằng lớp sandbox: module dùng
        // nhận lớp bọc, và lớp bọc vẫn kiểm chữ ký thật.
        let app = TestApp::builder(test)
            .provide::<dyn IdentityVerifier>(fake.clone())
            .build()
            .await
            .unwrap();
        let guarded = app.api::<dyn IdentityVerifier>().unwrap();
        assert!(
            !Arc::ptr_eq(&(fake.clone() as Arc<dyn IdentityVerifier>), &guarded),
            "not wrapped"
        );
        kiem_callback(guarded.as_ref(), tenant).await;
    })
    .await
    .unwrap();
}

/// Lớp bọc sandbox quyết theo KHÁCH, không theo mã: ở khách thật, mã `sandbox:…` (dù lấy từ callback hay dữ liệu
/// cũ) vẫn đi tới nhà cung cấp thật và không bao giờ ra `Verified` giả; ở sandbox, mã nào cũng nhận kết quả giả và
/// nhà cung cấp thật không bị gọi. Trước bản vá, khách thật nhận `Verified` giả cho mọi mã `sandbox:…`.
#[tokio::test]
async fn ma_sandbox_o_khach_that_khong_ra_verified_gia() {
    TestDatabase::run(async |test| {
        let fake = Arc::new(FakeIdentityVerifier::new());
        let app = TestApp::builder(test)
            .provide::<dyn IdentityVerifier>(fake.clone())
            .tenant("acme")
            .user_in("acme", "owner", 1, &["kernel.sandboxes.manage"])
            .build()
            .await
            .unwrap();
        let guarded = app.api::<dyn IdentityVerifier>().unwrap();
        let acme = app.tenant("acme").await.unwrap();
        assert!(!acme.is_sandbox());

        // Khách thật: mã `sandbox:` tới bản giả của nhà cung cấp (chưa có kết quả → `Pending`), không phải lớp bọc.
        for reference in ["sandbox:attempt", "sandbox:", "fake_kyc_none"] {
            let real = guarded.fetch(acme.id(), reference).await.unwrap();
            assert_eq!(real.status, OutcomeStatus::Pending, "{reference}");
            assert_ne!(real.assurance.as_deref(), Some("sandbox"), "{reference}");
        }
        // Nhà cung cấp đã xác thực thật một lượt: khách thật nhận đúng kết quả đó.
        fake.complete("fake_kyc_real", true, "Nguyen Van A", "001099000123");
        let real = guarded.fetch(acme.id(), "fake_kyc_real").await.unwrap();
        assert_eq!(real.status, OutcomeStatus::Verified);
        assert_eq!(real.assurance.as_deref(), Some("vneid_level_2"));

        // Sandbox của `acme`: kết quả giả, kể cả mã không mang tiền tố, và nhà cung cấp không bị hỏi (bản giả
        // đã có kết quả thật cho `fake_kyc_real` nhưng sandbox không nhận nó).
        let path = format!("/api/v1/kernel/tenants/{}/sandboxes", acme.id());
        let created = app
            .request(Method::POST, &path)
            .token("owner")
            .json(serde_json::json!({"name": "Try"}))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{:?}", created.json());
        let id: uuid::Uuid = created.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let sandbox = app.registry().tenant(TenantId::from_uuid(id)).await.unwrap();
        assert!(sandbox.is_sandbox());
        let asked = fake.fetched.lock().unwrap().len();
        let request = VerificationRequest::new(
            sandbox.id(),
            uuid::Uuid::now_v7(),
            PartyType::Individual,
            VerificationMethod::Vneid,
        );
        let session = guarded.start(request).await.unwrap();
        assert!(session.provider_reference().starts_with("sandbox:"));
        assert!(fake.started.lock().unwrap().is_empty(), "sandbox started a real attempt");
        for reference in ["sandbox:attempt", "fake_kyc_real"] {
            let fake_outcome = guarded.fetch(sandbox.id(), reference).await.unwrap();
            assert_eq!(fake_outcome.status, OutcomeStatus::Verified, "{reference}");
            assert_eq!(fake_outcome.assurance.as_deref(), Some("sandbox"), "{reference}");
            assert_eq!(fake_outcome.provider_reference, reference);
        }
        assert_eq!(fake.fetched.lock().unwrap().len(), asked, "sandbox asked the real provider");
    })
    .await
    .unwrap();
}

/// Khách không có trong sổ (vd job còn sót của một sandbox đã xoá hẳn) ở chế độ nhiều khách: lớp bọc TỪ CHỐI với
/// `tenant_not_found`, nhà cung cấp thật không bị gọi. Trước bản vá, lớp bọc coi khách lạ là khách thật và gọi
/// thẳng nhà cung cấp thật.
#[tokio::test]
async fn khach_khong_co_trong_so_khong_toi_doi_tac_that() {
    TestDatabase::run(async |test| {
        let fake = Arc::new(FakeIdentityVerifier::new());
        let app = TestApp::builder(test)
            .provide::<dyn IdentityVerifier>(fake.clone())
            .tenant("acme")
            .build()
            .await
            .unwrap();
        let guarded = app.api::<dyn IdentityVerifier>().unwrap();
        let missing = TenantId::from_uuid(uuid::Uuid::now_v7());

        let request = VerificationRequest::new(
            missing,
            uuid::Uuid::now_v7(),
            PartyType::Individual,
            VerificationMethod::Vneid,
        );
        let refused = guarded.start(request).await.unwrap_err();
        assert_eq!(refused.code(), "tenant_not_found");
        let refused = guarded.fetch(missing, "fake_kyc_any").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_not_found");
        assert!(fake.started.lock().unwrap().is_empty(), "the real provider was started");
        assert!(fake.fetched.lock().unwrap().is_empty(), "the real provider was asked");

        // Khách có trong sổ vẫn đi tới nhà cung cấp như cũ.
        let acme = app.tenant("acme").await.unwrap();
        guarded.fetch(acme.id(), "fake_kyc_any").await.unwrap();
        assert_eq!(fake.fetched.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}
