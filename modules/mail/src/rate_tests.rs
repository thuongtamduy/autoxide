//! Test hạn mức gửi thư theo khách trên database gate đang chọn: nhiều worker cùng hàng đợi không gửi quá mức, thư vượt
//! mức chờ (không bị bỏ, không tính lần thử), khách này hết lượt không chặn khách kia, khách tự hạ mức được.

use std::path::PathBuf;
use std::sync::Arc;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::mail::{Mail, Mailer};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration as SignedDuration, Timestamp};
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-rate-{}", uuid::Uuid::now_v7())))
    }

    /// Nội dung các thư đã ghi ra file.
    fn mails(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.0) else { return Vec::new() };
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    }

    /// Số thư đã gửi tới người nhận có `marker` trong địa chỉ.
    fn sent_to(&self, marker: &str) -> usize {
        self.mails().iter().filter(|mail| mail.contains(marker)).count()
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Module `mail` cấu hình bằng `pairs`, migrate, khởi động (job dọn theo lịch đã chạy xong) — một tiến trình mới.
async fn start(test: &TestDatabase, pairs: &[(&str, &str)]) -> (Modules, Database) {
    let (modules, database) = restart(test, pairs).await;
    modules.worker(4).unwrap().run_once().await.unwrap();
    (modules, database)
}

/// Như [`start`] trên database đã có hàng đợi: không chạy job nào (job dọn theo lịch đã chạy ở lần đầu).
pub(crate) async fn restart(test: &TestDatabase, pairs: &[(&str, &str)]) -> (Modules, Database) {
    let mut all = vec![("DATABASE_URL", test.url())];
    all.extend_from_slice(pairs);
    let source = ConfigSource::from_pairs(all);
    let mut modules = Modules::new(vec![Box::new(crate::module())]).unwrap();
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    modules.configure(&mut reader).unwrap();
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    (modules, database)
}

/// Cho cửa sổ đếm của mọi khách bắt đầu `ago` trước, và mọi thư đang chờ tới hạn ngay.
async fn time_passes(database: &Database, ago: SignedDuration) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql("UPDATE mail_throttle SET window_started_at = :at")
        .bind("at", Timestamp::now() - ago)
        .execute()
        .await
        .unwrap();
    tx.sql("UPDATE mail_jobs SET run_at = created_at WHERE completed_at IS NULL")
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Thư gửi (job `mail.send`) đang chờ: (số job, số job chưa tốn lần thử nào, số job hẹn sau `after`).
async fn waiting(database: &Database, after: Timestamp) -> (i64, i64, i64) {
    let sql = "SELECT COUNT(*), \
               SUM(CASE WHEN attempts = 0 THEN 1 ELSE 0 END), \
               SUM(CASE WHEN run_at > :after THEN 1 ELSE 0 END) \
               FROM mail_jobs WHERE kind = 'mail.send' AND completed_at IS NULL AND failed_at IS NULL";
    let row: (i64, Option<i64>, Option<i64>) =
        all_tenants(database).read_latest().sql(sql).bind("after", after).all().await.unwrap()[0];
    (row.0, row.1.unwrap_or(0), row.2.unwrap_or(0))
}

/// Bốn worker (như bốn tiến trình) cùng chạy hàng đợi một lượt.
async fn run_workers(modules: &Modules) -> usize {
    let workers: Vec<_> = (0..4).map(|_| modules.worker(8).unwrap()).collect();
    let (a, b, c, d) = tokio::join!(
        workers[0].run_once(),
        workers[1].run_once(),
        workers[2].run_once(),
        workers[3].run_once()
    );
    a.unwrap() + b.unwrap() + c.unwrap() + d.unwrap()
}

async fn queue(mailer: &Arc<dyn Mailer>, tenant: &TenantContext, prefix: &str, count: usize) {
    for index in 0..count {
        let mail = Mail::new(format!("{prefix}-{index}@example.com"), "Hello", "Hello there.");
        mailer.send(tenant, mail).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_worker_khong_gui_qua_muc_thu_vuot_muc_cho_khong_tinh_lan_thu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let directory = outbox.0.to_string_lossy().into_owned();
        let config = [
            ("AUTOXIDE_MAIL_FILE_DIR", directory.as_str()),
            ("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "3"),
            ("AUTOXIDE_MAIL_TENANT_PER_HOUR", "5"),
        ];
        let (modules, database) = start(test, &config).await;
        let mailer = modules.api::<dyn Mailer>().unwrap();
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        queue(&mailer, &tenant, "ada", 12).await;

        // Bốn worker cùng lúc: đúng 3 thư đi (mức mỗi phút), 9 thư chờ tới khi phút mở lại, không tốn lần thử nào.
        let before = Timestamp::now();
        assert_eq!(run_workers(&modules).await, 12);
        assert_eq!(outbox.sent_to("ada-"), 3);
        assert_eq!(waiting(&database, before + SignedDuration::from_secs(30)).await, (9, 9, 9));
        // Chưa tới giờ: không worker nào nhận lại.
        assert_eq!(run_workers(&modules).await, 0);

        // Qua một phút (tiến trình mới — bộ nhớ "khách đang hết lượt" theo đồng hồ thật, như một máy chủ khác): thêm 2
        // thư (chạm mức 5 mỗi giờ); thư còn lại chờ, ít nhất một thư chờ tới hết giờ.
        time_passes(&database, SignedDuration::from_secs(61)).await;
        let (modules, _) = restart(test, &config).await;
        let before = Timestamp::now();
        assert_eq!(run_workers(&modules).await, 9);
        assert_eq!(outbox.sent_to("ada-"), 5);
        let (count, untried, after_hour) =
            waiting(&database, before + SignedDuration::from_mins(50)).await;
        assert_eq!((count, untried), (7, 7));
        assert!(after_hour >= 1, "{after_hour}");

        // Qua thêm một phút: giờ vẫn hết lượt, không thư nào đi.
        time_passes(&database, SignedDuration::from_secs(122)).await;
        let (modules, _) = restart(test, &config).await;
        assert_eq!(run_workers(&modules).await, 7);
        assert_eq!(outbox.sent_to("ada-"), 5);

        // Qua một giờ: lại 3 thư (mức mỗi phút). Thư hoãn bao nhiêu lần cũng không vào dead-letter queue.
        time_passes(&database, SignedDuration::from_secs(3601)).await;
        let (modules, _) = restart(test, &config).await;
        assert_eq!(run_workers(&modules).await, 7);
        assert_eq!(outbox.sent_to("ada-"), 8);
        assert_eq!(waiting(&database, Timestamp::now()).await.0, 4);
        let sql = "SELECT COUNT(*) FROM mail_jobs WHERE failed_at IS NOT NULL";
        let failed: Vec<(i64,)> =
            all_tenants(&database).read_latest().sql(sql).all().await.unwrap();
        assert_eq!(failed[0].0, 0);
    })
    .await
    .unwrap();
}

/// Thư chờ không quay lại cùng lúc: tiến trình nhớ khách đang hết lượt, xếp thư thứ `k` quay lại sau `k × cửa sổ / mức`
/// — mỗi phút chỉ chừng `mức` thư quay lại, không phải cả hàng.
#[tokio::test]
async fn thu_cho_quay_lai_rai_deu_khong_don_mot_luc() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let directory = outbox.0.to_string_lossy().into_owned();
        let config = [
            ("AUTOXIDE_MAIL_FILE_DIR", directory.as_str()),
            ("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "2"),
            ("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0"),
        ];
        let (modules, database) = start(test, &config).await;
        let mailer = modules.api::<dyn Mailer>().unwrap();
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        queue(&mailer, &tenant, "bob", 10).await;
        // Một worker, một thư mỗi lượt: thư thứ 3 bị database từ chối, các thư sau xếp hàng trong bộ nhớ.
        let worker = modules.worker(1).unwrap();
        let before = Timestamp::now();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(outbox.sent_to("bob-"), 2);
        // 8 thư chờ, cách nhau 30 giây sau lúc phút mở lại (thứ 0 tới thứ 7: 60 tới 270 giây).
        let at = |seconds| waiting(&database, before + SignedDuration::from_secs(seconds));
        assert_eq!(at(50).await, (8, 8, 8));
        assert_eq!(at(130).await.2, 5);
        assert_eq!(at(280).await.2, 0);
    })
    .await
    .unwrap();
}

/// Chạy job (mỗi lượt một job) tới khi không còn job tới hạn: thư hoãn chưa tới hạn nên vòng lặp dừng.
async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

const MANAGE: &[&str] = &["kernel.settings.manage"];

#[tokio::test]
async fn khach_het_luot_khong_chan_khach_khac_va_tu_ha_muc_duoc() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
            .setting("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "4")
            .setting("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0")
            .tenant("a")
            .tenant("b")
            .user_in("a", "admin-a", 1, MANAGE)
            .user_in("b", "admin-b", 2, MANAGE)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let put = |who: &'static str, value: &'static str| {
            app.put("/api/v1/kernel/settings/mail.rate.per_minute")
                .token(who)
                .json(json!({"value": value}))
                .send()
        };
        // Khách A tự hạ mức xuống 2 thư mỗi phút; mức sai bị từ chối, nói rõ phải sửa gì.
        let lowered = put("admin-a", "2").await.unwrap();
        assert!(lowered.status_code().is_success(), "{}", lowered.text());
        let wrong = put("admin-a", "0").await.unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.text());
        assert!(wrong.text().contains("from 1 to 1000000"), "{}", wrong.text());
        // Khách B đặt 100: không nâng được quá mức của máy chủ (4).
        let raised = put("admin-b", "100").await.unwrap();
        assert!(raised.status_code().is_success(), "{}", raised.text());

        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let mailer = app.api::<dyn Mailer>().unwrap();
        queue(&mailer, &a, "tenant-a", 5).await;
        queue(&mailer, &b, "tenant-b", 6).await;
        drain(&app).await;
        // A: mức tự hạ (2). B: mức của máy chủ (4) — A hết lượt không chặn B, B không vượt máy chủ.
        assert_eq!(outbox.sent_to("tenant-a-"), 2);
        assert_eq!(outbox.sent_to("tenant-b-"), 4);
    })
    .await
    .unwrap();
}

/// Thư tài khoản có ngân sách riêng: thư thường dùng hết lượt thì thư tài khoản vẫn đi; thư tài khoản cũng có trần.
#[tokio::test]
async fn thu_tai_khoan_co_ngan_sach_rieng() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let directory = outbox.0.to_string_lossy().into_owned();
        let config = [
            ("AUTOXIDE_MAIL_FILE_DIR", directory.as_str()),
            ("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "2"),
            ("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0"),
            ("AUTOXIDE_MAIL_ACCOUNT_PER_MINUTE", "3"),
            ("AUTOXIDE_MAIL_ACCOUNT_PER_HOUR", "0"),
        ];
        let (modules, database) = start(test, &config).await;
        let mailer = modules.api::<dyn Mailer>().unwrap();
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        queue(&mailer, &tenant, "news", 6).await;
        assert_eq!(run_workers(&modules).await, 6);
        assert_eq!(outbox.sent_to("news-"), 2);

        for index in 0..5 {
            let mail =
                Mail::new(format!("reset-{index}@example.com"), "Reset", "Your link.").account();
            mailer.send(&tenant, mail).await.unwrap();
        }
        assert_eq!(run_workers(&modules).await, 5);
        assert_eq!(outbox.sent_to("reset-"), 3);
        assert_eq!(outbox.sent_to("news-"), 2);
    })
    .await
    .unwrap();
}
