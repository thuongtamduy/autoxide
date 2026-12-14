//! Backup theo lịch trên database gate đang chọn: ghi vào nơi lưu file, giữ đúng N
//! bản, hai worker cùng lúc chỉ ra một bản, lượt chết bị đánh hỏng, `autoxide doctor` cảnh báo.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::time::Timestamp;
use jiff::SignedDuration;
use std::sync::Arc;

use autoxide_kernel::host::backup::scheduled::{BackupOutcome, ScheduledBackups, latest_successes};
use autoxide_kernel::host::backup::{BACKUP_PREFIX, MANIFEST};
use autoxide_kernel::unstable::doctor::Status;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, ExprTrait as _, Query};

async fn app(test: &TestDatabase, settings: &[(&str, &str)]) -> (TestApp, Arc<MemoryStorage>) {
    let storage = Arc::new(MemoryStorage::new());
    let shared: Arc<dyn Storage> = storage.clone();
    let mut builder = TestApp::builder(test).provide::<dyn Storage>(shared);
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    (builder.build().await.unwrap(), storage)
}

async fn rows(app: &TestApp) -> Vec<(String, String)> {
    let backend = app.database().write().get_database_backend();
    let sql = "SELECT status, storage_prefix FROM kernel_backups ORDER BY started_at, id";
    app.database()
        .read()
        .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap()
        .iter()
        .map(|row| (row.try_get("", "status").unwrap(), row.try_get("", "storage_prefix").unwrap()))
        .collect()
}

async fn doctor_status(app: &TestApp) -> (Status, String) {
    let check = app
        .modules()
        .checks()
        .into_iter()
        .find(|(module, check)| *module == "kernel" && check.name == "backup_age")
        .unwrap()
        .1;
    let finding = check.run().await;
    (finding.status, finding.message)
}

#[tokio::test]
async fn backup_theo_lich_ghi_vao_storage_va_giu_n_ban() {
    TestDatabase::run(async |test| {
        let (app, storage) = app(test, &[("AUTOXIDE_BACKUP_KEEP", "2")]).await;
        // Chưa có bản nào: doctor cảnh báo.
        let (status, message) = doctor_status(&app).await;
        assert_eq!(status, Status::Warning, "{message}");
        assert!(message.contains("main (none yet)"), "{message}");

        let backups = app.api::<ScheduledBackups>().unwrap();
        let mut ids = Vec::new();
        for _ in 0..3 {
            let outcomes = backups.run().await.unwrap();
            assert_eq!(outcomes.len(), 1);
            let (name, outcome) = &outcomes[0];
            assert_eq!(name, "main");
            let BackupOutcome::Succeeded { id, size_bytes } = outcome else {
                panic!("{outcome:?}")
            };
            assert!(*size_bytes > 0);
            ids.push(*id);
        }
        // Còn đúng hai bản mới nhất, cả dòng lẫn file.
        let kept = rows(&app).await;
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(kept.iter().all(|(status, _)| status == "succeeded"));
        let keys = storage.keys().await.unwrap();
        for (index, id) in ids.iter().enumerate() {
            let manifest = format!("{BACKUP_PREFIX}main/{id}/{MANIFEST}");
            assert_eq!(keys.contains(&manifest), index > 0, "{manifest} in {keys:?}");
        }
        // Bản backup không chép file của bản trước (mặc định không chép file nào).
        assert!(keys.iter().all(|key| !key.contains("/files/")), "{keys:?}");

        let latest = latest_successes(app.database()).await.unwrap();
        assert_eq!(latest.len(), 1);
        let (status, message) = doctor_status(&app).await;
        assert_eq!(status, Status::Ok, "{message}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_lan_chay_cung_luc_chi_mot_ban_backup() {
    TestDatabase::run(async |test| {
        let (app, _storage) = app(test, &[]).await;
        let backups = app.api::<ScheduledBackups>().unwrap();
        let (first, second) = tokio::join!(backups.run(), backups.run());
        let outcomes: Vec<BackupOutcome> =
            first.unwrap().into_iter().chain(second.unwrap()).map(|(_, outcome)| outcome).collect();
        let succeeded =
            outcomes.iter().filter(|o| matches!(o, BackupOutcome::Succeeded { .. })).count();
        assert!(succeeded >= 1, "{outcomes:?}");
        // Hai lượt chồng nhau: lượt sau nhận "đang chạy"; hai lượt nối nhau: cả hai xong. Không bao
        // giờ có hai dòng `running` cùng lúc (unique `active_key`), và không lượt nào hỏng.
        assert!(
            outcomes.iter().all(|o| !matches!(o, BackupOutcome::Failed { .. })),
            "{outcomes:?}"
        );
        assert!(rows(&app).await.iter().all(|(status, _)| status == "succeeded"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn backup_dang_running_ma_tien_trinh_chet_thi_danh_failed() {
    TestDatabase::run(async |test| {
        let (app, _storage) = app(test, &[]).await;
        let backups = app.api::<ScheduledBackups>().unwrap();
        backups.run().await.unwrap();
        // Giả một lượt đang chạy của tiến trình đã chết từ lâu: nhịp cũ, vẫn giữ `active_key`.
        let backend = app.database().write().get_database_backend();
        let sql = "UPDATE kernel_backups SET status = 'running', active_key = 'main', \
                   heartbeat_at = started_at";
        app.database()
            .write()
            .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
            .await
            .unwrap();
        // Nhịp cuối cách đây một giờ (quá 15 phút): lượt kia đã chết, lượt mới chạy được ngay.
        let old = Query::update()
            .table(Alias::new("kernel_backups"))
            .value(Alias::new("heartbeat_at"), Timestamp::now() - SignedDuration::from_hours(1))
            .to_owned();
        app.database().write().execute(&old).await.unwrap();

        let outcomes = backups.run().await.unwrap();
        assert!(matches!(outcomes[0].1, BackupOutcome::Succeeded { .. }), "{outcomes:?}");
        let statuses: Vec<String> =
            rows(&app).await.into_iter().map(|(status, _)| status).collect();
        assert_eq!(statuses, ["failed", "succeeded"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doctor_bao_khong_co_backup_tu_dong() {
    TestDatabase::run(async |test| {
        let (app, _storage) = app(test, &[("AUTOXIDE_BACKUP_INTERVAL_HOURS", "0")]).await;
        let (status, message) = doctor_status(&app).await;
        assert_eq!(status, Status::Warning);
        assert!(message.contains("AUTOXIDE_BACKUP_INTERVAL_HOURS=0"), "{message}");
    })
    .await
    .unwrap();
}

/// Bản được ghim (`autoxide upgrade --backup recent` dựa vào nó) không bị xoay vòng xoá dù
/// `AUTOXIDE_BACKUP_KEEP=1`; hết hạn ghim thì xoay vòng như thường.
#[tokio::test]
async fn ban_ghim_khong_bi_xoay_vong_xoa() {
    TestDatabase::run(async |test| {
        let (app, storage) = app(test, &[("AUTOXIDE_BACKUP_KEEP", "1")]).await;
        let backups = app.api::<ScheduledBackups>().unwrap();
        let first = match &backups.run().await.unwrap()[0].1 {
            BackupOutcome::Succeeded { id, .. } => *id,
            other => panic!("{other:?}"),
        };
        let until = Timestamp::now() + SignedDuration::from_hours(24);
        autoxide_kernel::host::backup::scheduled::pin(app.database(), &[first], until)
            .await
            .unwrap();
        for _ in 0..2 {
            backups.run().await.unwrap();
        }
        let manifest = format!("{BACKUP_PREFIX}main/{first}/{MANIFEST}");
        assert!(storage.keys().await.unwrap().contains(&manifest), "bản ghim còn file");
        assert_eq!(rows(&app).await.len(), 2, "bản ghim + bản mới nhất");
        let good =
            autoxide_kernel::host::backup::scheduled::newest_good(app.database()).await.unwrap();
        assert_ne!(good[0].id, first, "bản mới nhất vẫn là bản mới");

        // Hết hạn ghim: lượt sau xoá nó.
        let past = Timestamp::now() - SignedDuration::from_hours(1);
        autoxide_kernel::host::backup::scheduled::pin(app.database(), &[first], past)
            .await
            .unwrap();
        backups.run().await.unwrap();
        assert!(!storage.keys().await.unwrap().contains(&manifest), "hết hạn thì xoay vòng");
        assert_eq!(rows(&app).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Bảng có dữ liệu mà không module nào sở hữu: backup theo lịch vẫn chạy (dừng thì mất cả bản backup) nhưng ghi bảng bị
/// bỏ vào sổ `kernel_backups`, `autoxide doctor` cảnh báo kể tên, và `GET /api/v1/kernel/ops/backlog` liệt kê.
#[tokio::test]
async fn backup_theo_lich_bo_bang_khong_chu_thi_ghi_so_va_bao() {
    TestDatabase::run(async |test| {
        let storage: Arc<dyn Storage> = Arc::new(MemoryStorage::new());
        let app = TestApp::builder(test)
            .provide::<dyn Storage>(storage)
            .user("ops", 1, &["kernel.ops.read"])
            .build()
            .await
            .unwrap();
        let backend = app.database().write().get_database_backend();
        for sql in [
            "CREATE TABLE retired_order (id INTEGER, note TEXT)",
            "INSERT INTO retired_order (id, note) VALUES (1, 'a'), (2, 'b')",
        ] {
            app.database()
                .write()
                .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
                .await
                .unwrap();
        }

        let backups = app.api::<ScheduledBackups>().unwrap();
        let outcomes = backups.run().await.unwrap();
        assert!(matches!(outcomes[0].1, BackupOutcome::Succeeded { .. }), "{outcomes:?}");
        let latest = latest_successes(app.database()).await.unwrap();
        assert_eq!(latest[0].left_out, ["retired_order"]);
        let sql = "SELECT left_out FROM kernel_backups";
        let stored: Option<String> = app
            .database()
            .read()
            .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "left_out")
            .unwrap();
        assert_eq!(stored.as_deref(), Some("retired_order"));

        let (status, message) = doctor_status(&app).await;
        assert_eq!(status, Status::Warning, "{message}");
        assert!(message.contains("main (retired_order)"), "{message}");

        let answer = app.get("/api/v1/kernel/ops/backlog").token("ops").send().await.unwrap();
        assert_eq!(answer.status_code(), autoxide_testkit::http::StatusCode::OK);
        let main = &answer.json()["data"]["databases"][0];
        assert_eq!(main["last_backup_left_out"], serde_json::json!(["retired_order"]), "{main}");

        // Bảng được dọn: bản sau đủ, doctor hết cảnh báo, danh sách rỗng.
        let sql = "DROP TABLE retired_order";
        app.database()
            .write()
            .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
            .await
            .unwrap();
        backups.run().await.unwrap();
        let latest = latest_successes(app.database()).await.unwrap();
        assert!(latest[0].left_out.is_empty(), "{latest:?}");
        let (status, message) = doctor_status(&app).await;
        assert_eq!(status, Status::Ok, "{message}");
    })
    .await
    .unwrap();
}

// Chạy worker tới khi job backup đã được nhận (xong, hay hoãn tới tương lai): mỗi lượt worker của test nhận một số
// job giới hạn của module `kernel`, job định kỳ khác có thể tới lượt trước.
async fn run_until_backup_taken(app: &TestApp) {
    for _ in 0..50 {
        app.run_jobs().await.unwrap();
        let jobs = backup_job(app).await;
        if jobs.iter().all(|(completed, run_at)| completed.is_some() || *run_at > Timestamp::now())
        {
            return;
        }
    }
    panic!("the backup job was never taken: {:?}", backup_job(app).await);
}

// Job `kernel.backup` trong hàng đợi: (đã xong chưa, hẹn chạy lúc nào).
async fn backup_job(app: &TestApp) -> Vec<(Option<Timestamp>, Timestamp)> {
    let backend = app.database().write().get_database_backend();
    let sql = "SELECT completed_at, run_at FROM kernel_jobs WHERE kind = 'kernel.backup'";
    app.database()
        .write()
        .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap()
        .iter()
        .map(|row| (row.try_get("", "completed_at").unwrap(), row.try_get("", "run_at").unwrap()))
        .collect()
}

/// Tiến trình vừa khởi động: job backup theo lịch không chạy ngay mà tự hoãn tới hết
/// `AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES` — không bản backup nào, job vẫn chờ trong hàng đợi (chưa xong), hẹn sau ít nhất
/// khoảng chờ trừ thời gian test đã chạy (không đo giờ thật: khoảng chờ 30 phút, so với mốc trước 25 phút).
#[tokio::test]
async fn backup_dau_sau_khoi_dong_bi_hoan() {
    TestDatabase::run(async |test| {
        let (app, storage) = app(test, &[("AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES", "30")]).await;
        run_until_backup_taken(&app).await;
        assert!(rows(&app).await.is_empty(), "không lượt backup nào");
        let keys = storage.keys().await.unwrap();
        assert!(keys.iter().all(|key| !key.starts_with(BACKUP_PREFIX)), "{keys:?}");
        let jobs = backup_job(&app).await;
        assert_eq!(jobs.len(), 1, "{jobs:?}");
        let (completed, run_at) = jobs[0];
        assert_eq!(completed, None, "job chưa xong, chỉ hoãn");
        assert!(run_at > Timestamp::now() + SignedDuration::from_mins(25), "{run_at}");
    })
    .await
    .unwrap();
}

/// Khoảng chờ 0: job backup theo lịch chạy ngay ở lượt worker đầu, như trước khi có khoảng chờ.
#[tokio::test]
async fn backup_dau_khong_cho_khi_khoang_cho_bang_0() {
    TestDatabase::run(async |test| {
        let (app, _storage) = app(test, &[("AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES", "0")]).await;
        run_until_backup_taken(&app).await;
        let done: Vec<String> = rows(&app).await.into_iter().map(|(status, _)| status).collect();
        assert_eq!(done, ["succeeded"]);
        assert!(backup_job(&app).await.iter().all(|(completed, _)| completed.is_some()));
    })
    .await
    .unwrap();
}

/// Tiến trình khởi động lại liên tục (mỗi tiến trình mới lại muốn chờ): job đã nằm trong hàng đợi lâu hơn khoảng chờ dài
/// nhất thì chạy, không bị hoãn mãi. Giả "xếp từ lâu" bằng cách lùi `created_at` của job, không chờ giờ thật.
#[tokio::test]
async fn backup_khong_bi_hoan_mai_khi_khoi_dong_lai_lien_tuc() {
    TestDatabase::run(async |test| {
        let (app, _storage) = app(test, &[("AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES", "30")]).await;
        run_until_backup_taken(&app).await;
        assert!(rows(&app).await.is_empty(), "lần đầu bị hoãn");
        let long_ago = Timestamp::now() - SignedDuration::from_hours(2);
        let update = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("created_at"), long_ago)
            .value(Alias::new("run_at"), long_ago)
            .and_where(sea_orm::sea_query::Expr::col(Alias::new("kind")).eq("kernel.backup"))
            .to_owned();
        app.database().write().execute(&update).await.unwrap();
        run_until_backup_taken(&app).await;
        let done: Vec<String> = rows(&app).await.into_iter().map(|(status, _)| status).collect();
        assert_eq!(done, ["succeeded"]);
    })
    .await
    .unwrap();
}
