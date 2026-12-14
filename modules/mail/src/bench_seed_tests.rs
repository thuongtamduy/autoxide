//! Test của `mail.bench_seed` (file riêng: luật `raw-database` của `cargo xtask check` miễn file `*_tests.rs`).

use autoxide_kernel::secret::SecretKey;
use autoxide_testkit::bench_seed::CONFIRM;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

use super::*;

#[tokio::test]
async fn sinh_nhat_ky_thu_roi_tu_choi_chay_lan_hai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("reader", 1, &["mail.messages.read", "mail.bounces.read"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
        let (users, admins): (Vec<Uuid>, Vec<Uuid>) =
            ((0..20).map(|_| Uuid::now_v7()).collect(), vec![Uuid::now_v7()]);
        bench_seed::write_ids(&ids, bench_seed::USERS_KEY, &users).unwrap();
        bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &admins).unwrap();
        let secrets = Arc::new(SecretKey::new(app.database().clone(), None));
        let log = Arc::new(MessageLog::new(secrets));
        let task = task(
            app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
            log.clone(),
            Later::ready(None),
        );
        let raw = [
            format!("confirm={CONFIRM}"),
            "count=1500".to_owned(),
            format!("ids={}", ids.display()),
        ];
        let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
        assert!(report.starts_with("Made 1500 mail log rows and 15 bounce"), "{report}");
        let tenant = app.default_tenant();
        let read = tenant.db().read();
        assert_eq!(read.find::<MailMessage>().count().await.unwrap(), 1500);
        assert_eq!(read.find::<MailBounce>().count().await.unwrap(), 15);
        // Không thư nào còn chờ gửi: worker không gọi SMTP.
        let open = read
            .find::<MailMessage>()
            .filter(MailMessage::STATUS.is_in(["queued".to_owned(), "waiting".to_owned()]))
            .count()
            .await
            .unwrap();
        assert_eq!(open, 0);
        // Thư tới admin gắn tài khoản của admin (bản xuất dữ liệu cá nhân).
        let admin = read
            .find::<MailMessage>()
            .filter(MailMessage::USER_ID.eq(Some(admins[0])))
            .count()
            .await
            .unwrap();
        assert!(admin >= i64::try_from(1500 / ADMIN_EVERY).unwrap(), "{admin}");

        // Đọc qua REST: trang đầu mới nhất trước, lọc trạng thái, tra theo địa chỉ (mã băm khớp khoá của khách).
        let page: Value =
            app.get("/api/v1/mail/messages?limit=50").token("reader").send().await.unwrap().json();
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 50);
        let ids_in_page: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        let mut sorted = ids_in_page.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(ids_in_page, sorted);
        let answer = app
            .get("/api/v1/mail/messages?status=bounced&email=bench-admin-0@example.com")
            .token("reader")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let answer = app
            .get("/api/v1/mail/messages?email=bench-admin-0@example.com&limit=100")
            .token("reader")
            .send()
            .await
            .unwrap();
        let found = answer.json()["data"].as_array().unwrap().len();
        assert!(found >= 1, "{found}");
        let answer =
            app.get("/api/v1/mail/bounces?suppressed=true").token("reader").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        // Lần hai: database đã có dữ liệu → từ chối.
        let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
        assert_eq!(error.code(), "task_refused");
        std::fs::remove_file(ids).unwrap();
    })
    .await
    .unwrap();
}
