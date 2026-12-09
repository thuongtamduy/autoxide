//! Sổ bên xử lý — cùng bên nhận dưới khoá mới (G22 mục 5), cả SQLite và Postgres: một dòng cũ chỉ một khoá mới kế
//! thừa; khoá cũ quay lại thì thôi là khoá mới; hồ sơ nêu khoá cũ (qua mọi lần đổi khoá) phủ khoá mới; cảnh báo "khai
//! lần chuyển đầu muộn" chỉ khi còn cần hồ sơ.

use autoxide_kernel::privacy::{Processor, ProcessorService, data_kind};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::tests::call;
use crate::transfers_tests::{Vendors, ai, app, at, by_key, doctor, rows, seen_since, snapshot};

/// Cùng bên nhận với [`ai`] (cùng tên, cùng nước) dưới khoá `key`.
fn same_party(key: &str) -> Processor {
    Processor::new(key, "api.example.com", ProcessorService::Ai)
        .data([data_kind::FREE_TEXT])
        .country(Some("US"))
}

async fn file(app: &autoxide_testkit::TestApp, keys: &[&str]) {
    let submitted = Timestamp::now().to_rfc3339();
    let filing = json!({"kind": "initial", "submitted_at": submitted, "processor_keys": keys});
    let (status, body) = call(app, "POST", "/transfer-filings", "admin", Some(filing)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn hai_khoa_moi_cung_ben_chi_mot_khoa_ke_thua() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        vendors.set(vec![ai()]);
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        let since = at("2026-01-01T00:00:00Z");
        seen_since(&app, "vendor.ai", since).await;
        vendors.set(vec![same_party("vendor.ai_one"), same_party("vendor.ai_two")]);
        snapshot(&app).await;
        let inherited: Vec<String> = rows(&app)
            .await
            .into_iter()
            .filter(|row| row.key != "vendor.ai" && row.first_seen_at == since)
            .map(|row| row.key)
            .collect();
        assert_eq!(inherited.len(), 1, "{inherited:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_cu_quay_lai_roi_thoi_van_trong_so() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        vendors.set(vec![ai()]);
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        seen_since(&app, "vendor.ai", at("2026-01-01T00:00:00Z")).await;
        vendors.set(vec![same_party("vendor.ai_again")]);
        snapshot(&app).await;
        // Khoá cũ quay lại: nó lại là khoá của bên này, không còn "đã đổi sang khoá mới".
        vendors.set(vec![ai()]);
        snapshot(&app).await;
        let old = rows(&app).await.into_iter().find(|row| row.key == "vendor.ai").unwrap();
        assert_eq!((old.removed_at, old.replaced_by), (None, None));
        // Rồi thôi hẳn, chưa nộp: vẫn trong sổ dưới khoá cũ.
        vendors.set(vec![]);
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai");
        assert!(found["removed_at"].is_string(), "{found}");
        assert_eq!(found["filed"].as_bool(), Some(false), "{found}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ho_so_neu_khoa_cu_phu_khoa_moi_qua_moi_lan_doi() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        vendors.set(vec![ai()]);
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        seen_since(&app, "vendor.ai", at("2026-01-01T00:00:00Z")).await;
        file(&app, &["vendor.ai"]).await;
        // Một lần đổi khoá: hồ sơ nêu khoá cũ phủ khoá mới.
        vendors.set(vec![same_party("vendor.ai_b")]);
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai_b");
        assert_eq!(found["filed"].as_bool(), Some(true), "{found}");
        // Hai lần (A → B → C): vẫn phủ.
        vendors.set(vec![same_party("vendor.ai_c")]);
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai_c");
        assert_eq!(found["filed"].as_bool(), Some(true), "{found}");
        assert!(found["filing_due_at"].is_null(), "{found}");
        // Rồi thôi hẳn: hồ sơ nêu khoá đầu vẫn phủ — không nằm trong sổ "đã chuyển, chưa nộp".
        vendors.set(vec![]);
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn canh_bao_khai_muon_het_khi_da_nop() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        vendors.set(vec![ai()]);
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        seen_since(&app, "vendor.ai", at("2026-01-01T00:00:00Z")).await;
        let yesterday = (Timestamp::now() - Duration::from_hours(24)).to_rfc3339();
        let body = json!({"first_transfer_at": yesterday, "note": "Nothing went out before."});
        let (status, body) = call(&app, "PUT", "/processors/vendor.ai", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let late = "later than when the register first saw it abroad";
        assert!(doctor(&app).await.message.contains(late));
        file(&app, &["vendor.ai"]).await;
        let finding = doctor(&app).await;
        assert!(!finding.message.contains(late), "{finding:?}");
    })
    .await
    .unwrap();
}
