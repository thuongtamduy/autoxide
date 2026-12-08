//! Callback định danh gắn với khách (cả SQLite và Postgres): chữ ký của nhà cung cấp chỉ phủ thân callback, không
//! nói gửi cho khách nào, nên endpoint callback của một khách chỉ nhận callback nêu lượt xác thực CHÍNH khách đó đã
//! mở với nhà cung cấp. Callback hợp lệ của khách này gửi vào khách khác bị từ chối và không để lại dòng hay job nào.

use std::sync::Arc;

use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::identity::{IdentityVerifier, PartyType};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakeIdentityVerifier, TestApp, TestDatabase};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{KycGate, Subject};
use crate::tests::run_jobs;

/// Gửi callback ký đúng của lượt `reference` tới endpoint callback của khách có tên miền `host`.
async fn send(app: &TestApp, host: &str, reference: &str) -> (StatusCode, Value) {
    let (headers, body) = FakeIdentityVerifier::callback(reference);
    let mut request = app.post("/api/v1/compliance/kyc/callbacks/fake").host(host).bytes(body);
    for (name, value) in &headers {
        request = request.header(name, value);
    }
    let answer = request.header("content-type", "application/json").send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

/// Số callback đã lưu và số job xử lý callback đã xếp, ở mọi khách.
async fn stored(app: &TestApp) -> (usize, usize) {
    let every = autoxide_testkit::all_tenants(app.database());
    let callbacks: Vec<(String,)> = every
        .read()
        .sql("SELECT provider_reference FROM compliance_kyc_callbacks")
        .all()
        .await
        .unwrap();
    let jobs: Vec<(String,)> = every
        .read()
        .sql("SELECT kind FROM compliance_jobs WHERE kind = 'compliance.kyc_process'")
        .all()
        .await
        .unwrap();
    (callbacks.len(), jobs.len())
}

/// Mở lượt xác thực cho `subject` ở khách `tenant`; trả mã lượt ở nhà cung cấp.
async fn start(app: &TestApp, tenant: TenantId, subject: &Subject) -> String {
    let gate = app.api::<dyn KycGate>().unwrap();
    let session = gate.start(tenant, subject.clone(), PartyType::Individual, None).await.unwrap();
    FakeIdentityVerifier::reference(session.attempt_id)
}

#[tokio::test]
async fn callback_cua_khach_nay_khong_vao_duoc_khach_khac() {
    TestDatabase::run(async |test| {
        let verifier = Arc::new(FakeIdentityVerifier::new());
        let app = TestApp::builder(test)
            .tenant("acme")
            .tenant("beta")
            .domain("acme", "acme.example")
            .domain("beta", "beta.example")
            .provide::<dyn IdentityVerifier>(verifier.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap().id();
        let beta = app.tenant("beta").await.unwrap().id();
        let gate = app.api::<dyn KycGate>().unwrap();
        // Cùng một người (cùng ID) có hồ sơ ở cả hai khách; mỗi khách một lượt riêng.
        let subject = Subject::User(Uuid::from_u128(7));
        let acme_ref = start(&app, acme, &subject).await;
        let beta_ref = start(&app, beta, &subject).await;
        verifier.complete(&acme_ref, true, "NGUYEN VAN A", "001099012345");

        // Callback ký đúng của lượt ở `acme` gửi vào `beta`: từ chối, không lưu, không job.
        let (status, problem) = send(&app, "beta.example", &acme_ref).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
        assert_eq!(problem["code"], "compliance.kyc_callback_unknown", "{problem}");
        // Ngược lại, lượt của `beta` gửi vào `acme` cũng vậy; mã không ai mở cũng vậy.
        let (status, _) = send(&app, "acme.example", &beta_ref).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = send(&app, "acme.example", "fake_kyc_unknown").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(stored(&app).await, (0, 0));
        run_jobs(&app).await;
        assert!(verifier.fetched.lock().unwrap().is_empty(), "a refused callback was processed");
        assert_eq!(gate.status(beta, subject.clone()).await.unwrap().status, "pending");

        // Đúng khách: nhận; gửi lại cùng callback vẫn nhận (nhà cung cấp gửi lại khi chưa thấy trả lời), áp một lần.
        for _ in 0..2 {
            let (status, body) = send(&app, "acme.example", &acme_ref).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        }
        assert_eq!(stored(&app).await, (2, 2));
        run_jobs(&app).await;
        assert_eq!(gate.status(acme, subject.clone()).await.unwrap().status, "verified");
        assert_eq!(gate.status(beta, subject.clone()).await.unwrap().status, "pending");
        // Lượt đã xong vẫn là lượt của khách: gửi lại muộn vẫn nhận, không đổi gì.
        let (status, _) = send(&app, "acme.example", &acme_ref).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        run_jobs(&app).await;
        assert_eq!(gate.status(acme, subject.clone()).await.unwrap().status, "verified");
        // Sau tất cả, `beta` vẫn không có callback hay hồ sơ đã xác thực nào từ lượt của `acme`.
        let (status, _) = send(&app, "beta.example", &acme_ref).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(gate.status(beta, subject).await.unwrap().status, "pending");
    })
    .await
    .unwrap();
}

/// Đặt nhà cung cấp của lượt xác thực có mã `reference` (mọi khách, chỉ test).
async fn set_provider(app: &TestApp, reference: &str, provider: &str) {
    use crate::entity::kyc_attempt::Model as Attempt;
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .update::<Attempt>()
        .set(Attempt::PROVIDER, provider.to_owned())
        .filter(Attempt::PROVIDER_REFERENCE.eq(reference.to_owned()))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Bộ lọc nhà cung cấp: cùng mã lượt nhưng lượt đó mở với nhà cung cấp KHÁC thì callback không khớp (404, không
/// lưu, không job) — mã lượt chỉ có nghĩa trong phạm vi một nhà cung cấp. Trả lại đúng nhà cung cấp thì khớp.
#[tokio::test]
async fn cung_ma_luot_khac_nha_cung_cap_thi_khong_khop() {
    TestDatabase::run(async |test| {
        let verifier = Arc::new(FakeIdentityVerifier::new());
        let app = TestApp::builder(test)
            .tenant("acme")
            .domain("acme", "acme.example")
            .provide::<dyn IdentityVerifier>(verifier.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap().id();
        let subject = Subject::User(Uuid::from_u128(11));
        let reference = start(&app, acme, &subject).await;
        verifier.complete(&reference, true, "NGUYEN VAN B", "001099054321");

        set_provider(&app, &reference, "other").await;
        let (status, problem) = send(&app, "acme.example", &reference).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
        assert_eq!(problem["code"], "compliance.kyc_callback_unknown", "{problem}");
        assert_eq!(stored(&app).await, (0, 0));

        set_provider(&app, &reference, "fake").await;
        let (status, body) = send(&app, "acme.example", &reference).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(stored(&app).await, (1, 1));
    })
    .await
    .unwrap();
}

/// Callback vào khách sandbox: chữ ký đúng của nhà cung cấp, mã lượt là mã giả `sandbox:…` của chính lượt sandbox
/// đó. Callback được nhận và hồ sơ `verified` nhờ lớp bọc sandbox (nhà cung cấp thật không bị hỏi). Cùng callback gửi
/// vào khách THẬT bị từ chối: lượt giả không thuộc khách nào khác.
#[tokio::test]
async fn callback_vao_khach_sandbox() {
    use autoxide_testkit::http::Method;
    TestDatabase::run(async |test| {
        let verifier = Arc::new(FakeIdentityVerifier::new());
        let app = TestApp::builder(test)
            .tenant("acme")
            .domain("acme", "acme.example")
            .user_in("acme", "owner", 1, &["kernel.sandboxes.manage"])
            .provide::<dyn IdentityVerifier>(verifier.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let created = app
            .request(Method::POST, &format!("/api/v1/kernel/tenants/{}/sandboxes", acme.id()))
            .token("owner")
            .json(serde_json::json!({"name": "Try"}))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{:?}", created.json());
        let id: Uuid = created.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        crate::tests::run_jobs(&app).await;
        let sandbox = TenantId::from_uuid(id);
        assert!(app.registry().tenant(sandbox).await.unwrap().is_sandbox());

        let gate = app.api::<dyn KycGate>().unwrap();
        let subject = Subject::User(Uuid::from_u128(12));
        let party = PartyType::Individual;
        let session = gate.start(sandbox, subject.clone(), party, None).await.unwrap();
        // Mã giả của lượt sandbox, đọc từ sổ lượt (chỉ lượt của khách sandbox có mã `sandbox:`).
        let every = autoxide_testkit::all_tenants(app.database());
        let references: Vec<(String,)> = every
            .read()
            .sql("SELECT provider_reference FROM compliance_kyc_attempts WHERE provider_reference LIKE 'sandbox:%'")
            .all()
            .await
            .unwrap();
        assert_eq!(references.len(), 1, "{session:?}");
        let reference = references[0].0.clone();

        // Vào khách thật: từ chối; không để lại gì.
        let (status, problem) = send(&app, "acme.example", &reference).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
        assert_eq!(problem["code"], "compliance.kyc_callback_unknown", "{problem}");

        // Vào khách sandbox (người chủ khách vào sandbox bằng uỷ quyền `Autoxide-Tenant`): nhận.
        let (headers, body) = FakeIdentityVerifier::callback(&reference);
        let mut request = app
            .post("/api/v1/compliance/kyc/callbacks/fake")
            .header("autoxide-tenant", &id.to_string())
            .bytes(body);
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        let answer = request.header("content-type", "application/json").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{:?}", answer.body());
        crate::tests::run_jobs(&app).await;
        assert_eq!(gate.status(sandbox, subject).await.unwrap().status, "verified");
        assert!(verifier.fetched.lock().unwrap().is_empty(), "the real provider was asked");
    })
    .await
    .unwrap();
}
