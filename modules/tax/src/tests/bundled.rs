//! Gói thuế đi kèm máy chủ: job `tax.import_bundled` (chạy hằng giờ) chỉ nhập khi gói đi kèm mới hơn bản trong
//! database, và lệnh `autoxide task tax.import_pack` (gói đi kèm hay file). Chỉ khẳng định hành vi đang có.

use super::*;

async fn bare(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ops", 1, &["tax.read", "tax.packs_manage"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

fn bundled() -> Value {
    serde_json::from_str(crate::pack::BUNDLED_VN).unwrap()
}

fn bundled_version() -> i64 {
    bundled()["version"].as_i64().unwrap()
}

/// Phiên bản của các gói đã nhập, tăng dần.
async fn versions(app: &TestApp) -> Vec<i64> {
    let (status, packs) = call(app, "GET", "/packs", "ops", None).await;
    assert_eq!(status, StatusCode::OK, "{packs}");
    let mut found: Vec<i64> = packs["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pack| pack["version"].as_i64().unwrap())
        .collect();
    found.sort_unstable();
    found
}

/// Một lượt worker: lịch `tax.import_bundled` tới hạn ngay khi máy chủ chạy.
async fn run_jobs(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    worker.run_once().await.unwrap();
}

/// Gói `vn` khác nội dung gói đi kèm, với phiên bản `version`.
async fn import_vn(app: &TestApp, version: i64) {
    let mut pack = bundled();
    pack["version"] = json!(version);
    pack["source_note"] = json!(format!("test copy {version}"));
    let (status, body) = call(app, "POST", "/packs", "ops", Some(json!({"pack": pack}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn job_nhap_goi_di_kem_khi_chua_co() {
    TestDatabase::run(async |test| {
        let app = bare(test).await;
        assert!(versions(&app).await.is_empty());
        run_jobs(&app).await;
        assert_eq!(versions(&app).await, [bundled_version()]);
        // Chạy lại vô hại.
        run_jobs(&app).await;
        assert_eq!(versions(&app).await, [bundled_version()]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_nhap_goi_di_kem_khi_ban_trong_database_cu_hon() {
    TestDatabase::run(async |test| {
        let app = bare(test).await;
        let older = bundled_version() - 1;
        import_vn(&app, older).await;
        run_jobs(&app).await;
        assert_eq!(versions(&app).await, [older, bundled_version()]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_khong_ha_goi_moi_hon_ban_di_kem() {
    TestDatabase::run(async |test| {
        let app = bare(test).await;
        let newer = bundled_version() + 1;
        import_vn(&app, newer).await;
        run_jobs(&app).await;
        assert_eq!(versions(&app).await, [newer]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lenh_import_pack_bao_da_nhap_hay_da_co() {
    TestDatabase::run(async |test| {
        let app = bare(test).await;
        let tasks = app.modules().tasks().unwrap();
        let (_, task) = tasks.iter().find(|(name, _)| name == "tax.import_pack").unwrap();
        let version = bundled_version();
        let rates = bundled()["rates"].as_array().unwrap().len();

        let report = task.run(&task.parse(&[]).unwrap()).await.unwrap();
        assert_eq!(report, format!("Imported tax pack `vn` version {version} ({rates} rates)."));
        let report = task.run(&task.parse(&[]).unwrap()).await.unwrap();
        assert_eq!(report, format!("Tax pack `vn` version {version} is already imported."));

        // Gói từ file.
        let dir = std::env::temp_dir().join(format!("autoxide-tax-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut pack = bundled();
        pack["version"] = json!(version + 1);
        let path = dir.join("pack.json");
        std::fs::write(&path, pack.to_string()).unwrap();
        let argument = format!("path={}", path.display());
        let report = task.run(&task.parse(&[argument]).unwrap()).await.unwrap();
        assert_eq!(
            report,
            format!("Imported tax pack `vn` version {} ({rates} rates).", version + 1)
        );
        assert_eq!(versions(&app).await, [version, version + 1]);

        let missing = format!("path={}", dir.join("missing.json").display());
        let error = task.run(&task.parse(&[missing]).unwrap()).await.unwrap_err();
        assert_eq!(error.code(), "tax.pack_unreadable");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Gói đi kèm không có lỗ thời gian: mỗi (vùng, nhóm, tầng) có thuế suất liền mạch từ ngày đầu của gói tới không thời
/// hạn. Lỗ làm dòng hàng bị tính thiếu một tầng thuế mà không báo gì (bia 01/7–31/12/2025 từng thiếu thuế TTĐB).
#[test]
fn goi_di_kem_khong_co_lo_thoi_gian() {
    let pack = bundled();
    let rates = pack["rates"].as_array().unwrap();
    let start = rates.iter().map(|rate| rate["effective_from"].as_str().unwrap()).min().unwrap();
    // (vùng, nhóm, tầng) → các khoảng (từ, tới) của thuế suất.
    type Windows = Vec<(String, Option<String>)>;
    let mut windows: std::collections::BTreeMap<(String, String, i64), Windows> =
        std::collections::BTreeMap::new();
    for rate in rates {
        let key = (
            rate["jurisdiction"].as_str().unwrap().to_owned(),
            rate["category_code"].as_str().unwrap().to_owned(),
            rate["stage"].as_i64().unwrap(),
        );
        let to = rate["effective_to"].as_str().map(str::to_owned);
        windows
            .entry(key)
            .or_default()
            .push((rate["effective_from"].as_str().unwrap().to_owned(), to));
    }
    for (key, mut list) in windows {
        list.sort();
        assert_eq!(list[0].0, start, "{key:?} không bắt đầu từ ngày đầu của gói");
        for pair in list.windows(2) {
            assert_eq!(
                pair[0].1.as_deref(),
                Some(pair[1].0.as_str()),
                "{key:?} có lỗ hay chồng ngày"
            );
        }
        assert_eq!(list.last().unwrap().1, None, "{key:?} hết hạn mà không có dòng tiếp");
    }
}
