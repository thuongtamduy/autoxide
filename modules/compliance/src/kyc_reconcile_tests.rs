//! Job `compliance.kyc_reconcile` (cả SQLite và Postgres): lượt `pending` mà callback không tới được (tới trước khi
//! mã lượt kịp lưu → 404 → nhà cung cấp không gửi lại) được hỏi lại định kỳ qua đúng đường của callback.

use std::sync::Arc;

use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::identity::{IdentityVerifier, PartyType};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakeIdentityVerifier, TestApp, TestDatabase};
use uuid::Uuid;

use crate::api::{KycGate, Subject};
use crate::entity::kyc_attempt::Model as Attempt;
use crate::tests::run_jobs;

async fn build(test: &TestDatabase) -> (TestApp, Arc<FakeIdentityVerifier>, TenantId, TenantId) {
    let verifier = Arc::new(FakeIdentityVerifier::new());
    let app = TestApp::builder(test)
        .tenant("acme")
        .tenant("beta")
        .domain("acme", "acme.example")
        .provide::<dyn IdentityVerifier>(verifier.clone())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let acme = app.tenant("acme").await.unwrap().id();
    let beta = app.tenant("beta").await.unwrap().id();
    (app, verifier, acme, beta)
}

async fn start(app: &TestApp, tenant: TenantId, user: u128) -> (Subject, String) {
    let gate = app.api::<dyn KycGate>().unwrap();
    let subject = Subject::User(Uuid::from_u128(user));
    let session = gate.start(tenant, subject.clone(), PartyType::Individual, None).await.unwrap();
    (subject, FakeIdentityVerifier::reference(session.attempt_id))
}

/// Đổi tuổi (`created_at` lùi `age`) của lượt có mã `reference`.
async fn age(app: &TestApp, reference: &str, age: Duration) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .update::<Attempt>()
        .set(Attempt::CREATED_AT, Timestamp::now() - age)
        .filter(Attempt::PROVIDER_REFERENCE.eq(reference.to_owned()))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

async fn status(app: &TestApp, tenant: TenantId, subject: &Subject) -> String {
    app.api::<dyn KycGate>().unwrap().status(tenant, subject.clone()).await.unwrap().status
}

/// Callback tới trước khi mã lượt lưu: 404; sau đó job hỏi lại thấy kết quả và hồ sơ `verified`, ở đúng khách.
#[tokio::test]
async fn luot_pending_bi_mat_callback_duoc_hoi_lai() {
    TestDatabase::run(async |test| {
        let (app, verifier, acme, beta) = build(test).await;
        let (acme_subject, acme_ref) = start(&app, acme, 21).await;
        let (beta_subject, beta_ref) = start(&app, beta, 21).await;
        verifier.complete(&acme_ref, true, "NGUYEN VAN A", "001099012345");
        // Lượt của `beta` đã có kết quả ở nhà cung cấp, nhưng còn mới (dưới hạn chờ): chưa hỏi.
        verifier.complete(&beta_ref, true, "TRAN VAN B", "001099099999");

        // Callback ký đúng nhưng tới lúc mã lượt chưa lưu → 404 (mô phỏng bằng mã chưa ai mở).
        let (headers, body) = FakeIdentityVerifier::callback("fake_kyc_not_saved_yet");
        let mut request =
            app.post("/api/v1/compliance/kyc/callbacks/fake").host("acme.example").bytes(body);
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        let answer = request.header("content-type", "application/json").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);

        age(&app, &acme_ref, Duration::from_hours(1)).await;
        run_jobs(&app).await;
        assert_eq!(status(&app, acme, &acme_subject).await, "verified");
        // Lượt mới của `beta` không bị hỏi; ở đâu cũng chỉ hỏi đúng mã đã mở.
        assert_eq!(status(&app, beta, &beta_subject).await, "pending");
        assert_eq!(*verifier.fetched.lock().unwrap(), std::slice::from_ref(&acme_ref));

        // Chạy lại vô hại: lượt đã xong không bị hỏi nữa.
        run_jobs(&app).await;
        assert_eq!(*verifier.fetched.lock().unwrap(), [acme_ref]);
    })
    .await
    .unwrap();
}

/// Lượt quá cũ (phiên đã hết hạn từ lâu), lượt của nhà cung cấp khác và lượt chưa có mã thật không bị hỏi.
#[tokio::test]
async fn khong_hoi_luot_qua_cu_khac_nha_cung_cap_hay_chua_co_ma() {
    TestDatabase::run(async |test| {
        let (app, verifier, acme, _) = build(test).await;
        let (old_subject, old_ref) = start(&app, acme, 31).await;
        let (other_subject, other_ref) = start(&app, acme, 32).await;
        let (_, unsaved_ref) = start(&app, acme, 33).await;
        for reference in [&old_ref, &other_ref, &unsaved_ref] {
            verifier.complete(
                reference,
                true,
                "NGUYEN VAN C",
                &format!("00109{}", reference.len()),
            );
        }
        age(&app, &old_ref, Duration::from_hours(24 * 10)).await;
        age(&app, &other_ref, Duration::from_hours(1)).await;
        age(&app, &unsaved_ref, Duration::from_hours(1)).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .update::<Attempt>()
            .set(Attempt::PROVIDER, "other".to_owned())
            .filter(Attempt::PROVIDER_REFERENCE.eq(other_ref.clone()))
            .exec()
            .await
            .unwrap();
        // `start` chưa gọi xong nhà cung cấp: mã còn là ID lượt thử.
        let attempt_id = unsaved_ref.trim_start_matches("fake_kyc_").to_owned();
        let attempt: Uuid = attempt_id.parse().unwrap();
        write
            .update::<Attempt>()
            .set(Attempt::PROVIDER_REFERENCE, attempt.to_string())
            .filter(Attempt::PROVIDER_REFERENCE.eq(unsaved_ref.clone()))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        run_jobs(&app).await;
        assert!(verifier.fetched.lock().unwrap().is_empty(), "{:?}", verifier.fetched);
        assert_eq!(status(&app, acme, &old_subject).await, "pending");
        assert_eq!(status(&app, acme, &other_subject).await, "pending");
    })
    .await
    .unwrap();
}
