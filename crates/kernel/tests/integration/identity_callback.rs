//! Callback của nhà cung cấp định danh (KYC): `verify_signed_callback` là hàm bắt buộc, không có đường nào nhận
//! callback mà không kiểm chữ ký. Chạy cho mọi bên cài trait trong repo: bản giả của testkit và lớp bọc sandbox
//! của kernel (thứ module nhận được qua `context.require`). Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::http::Headers;
use autoxide_kernel::identity::{IdentityVerifier, OutcomeStatus, verify_identity_callback};
use autoxide_testkit::{FakeIdentityVerifier, TestApp, TestDatabase};

// Chữ ký đúng thì nhận; sai chữ ký, thiếu chữ ký, chữ ký của thân khác, hay header chữ ký đầu không đọc được (dù bản
// trùng phía sau đúng) đều bị từ chối với `identity_callback_invalid`.
async fn kiem_callback(verifier: &dyn IdentityVerifier) {
    let (pairs, body) = FakeIdentityVerifier::callback("ref-42");
    let good = Headers::from_pairs(pairs.clone());
    let found = verify_identity_callback(verifier, &good, &body).await.unwrap();
    assert_eq!(found.provider_reference, "ref-42");
    assert_eq!(found.status, OutcomeStatus::Pending);
    let found = verifier.verify_signed_callback(&good, &body).await.unwrap();
    assert_eq!(found.provider_reference, "ref-42");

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
        let refused = verify_identity_callback(verifier, headers, body).await.unwrap_err();
        assert_eq!(refused.code(), "identity_callback_invalid", "{case}");
        let refused = verifier.verify_signed_callback(headers, body).await.unwrap_err();
        assert_eq!(refused.code(), "identity_callback_invalid", "{case}");
    }
}

#[tokio::test]
async fn callback_kiem_chu_ky_o_moi_ben_cai() {
    TestDatabase::run(async |test| {
        let fake = Arc::new(FakeIdentityVerifier::new());
        kiem_callback(fake.as_ref()).await;

        // Qua `TestApp::provide` (tức `context.provide`), kernel bọc hợp đồng đối tác bằng lớp sandbox: module dùng
        // nhận lớp bọc, và lớp bọc vẫn kiểm chữ ký thật.
        let app = TestApp::builder(test)
            .provide::<dyn IdentityVerifier>(fake.clone())
            .build()
            .await
            .unwrap();
        let guarded = app.api::<dyn IdentityVerifier>().unwrap();
        // Phiên `sandbox:` chỉ lớp bọc sandbox trả lời (bản giả trả `Pending`): đúng là đang thử lớp bọc.
        let sandboxed = guarded.fetch("sandbox:attempt").await.unwrap();
        assert_eq!(sandboxed.status, OutcomeStatus::Verified);
        assert_eq!(sandboxed.assurance.as_deref(), Some("sandbox"));
        kiem_callback(guarded.as_ref()).await;
    })
    .await
    .unwrap();
}
