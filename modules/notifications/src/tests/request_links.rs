//! Chủ thể không tài khoản xin lại link yêu cầu (`privacy.request_link_requested`, `privacy` giả): thư tới đúng địa
//! chỉ `privacy` trả, mang link hay token, đúng ngôn ngữ; event giao lại không gửi thư thứ hai; `privacy` trả `None` hay
//! địa chỉ bị từ chối thì không gửi gì. Chạy trên SQLite và Postgres.

use super::*;

use autoxide_kernel::event::Delivered;
use std::sync::Mutex;

use super::listeners::{Setup, mails_to, setup};
use crate::listeners;
use crate::service::NotificationsService;

/// `privacy` giả: thư cho từng `link_id` (`None`: không còn gì để gửi), và khách của mỗi lần hỏi.
struct FakeRequestLinks {
    mails: HashMap<Uuid, autoxide_privacy::api::RequestLinkMail>,
    asked: Mutex<Vec<TenantId>>,
}

#[autoxide_kernel::async_trait]
impl autoxide_privacy::api::RequestLinks for FakeRequestLinks {
    async fn request_link_mail(
        &self,
        tenant: &TenantContext,
        link_id: Uuid,
    ) -> Result<Option<autoxide_privacy::api::RequestLinkMail>, Error> {
        self.asked.lock().unwrap().push(tenant.id());
        Ok(self.mails.get(&link_id).cloned())
    }
}

/// Chủ thể không tài khoản xin lại link: thư tới đúng địa chỉ `privacy` trả, mang link (hay token khi khách chưa đặt
/// trang), đúng ngôn ngữ; event giao lại không gửi thư thứ hai; `privacy` trả `None` thì không gửi gì.
#[tokio::test]
async fn xin_link_yeu_cau_gui_thu_toi_dung_dia_chi_mot_lan() {
    use autoxide_kernel::event::EventHandler;
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let expires = Timestamp::now();
        let (with_page, with_token, gone) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let refused = Uuid::now_v7();
        let fake = Arc::new(FakeRequestLinks {
            mails: HashMap::from([
                (
                    with_page,
                    autoxide_privacy::api::RequestLinkMail::new(
                        "guest@example.com",
                        "en",
                        "r1.secret-a",
                        expires,
                        Some("https://app.example/rights?token=r1.secret-a".to_owned()),
                    ),
                ),
                (
                    with_token,
                    autoxide_privacy::api::RequestLinkMail::new(
                        "khach@example.com",
                        "vi",
                        "r1.secret-b",
                        expires,
                        None,
                    ),
                ),
                // Địa chỉ `privacy` nhận mà bên gửi thư không nhận: bỏ, không lỗi (event không thử lại mãi).
                (
                    refused,
                    autoxide_privacy::api::RequestLinkMail::new(
                        "a..b@example.com",
                        "en",
                        "r1.secret-c",
                        expires,
                        None,
                    ),
                ),
            ]),
            asked: Mutex::new(Vec::new()),
        });
        let links: Arc<dyn autoxide_privacy::api::RequestLinks> = fake.clone();
        let listener = listeners::PrivacyRequestLinkListener {
            service: app.api::<NotificationsService>().unwrap(),
            links: autoxide_kernel::module::Later::ready(Some(links)),
        };
        let event = |link_id: Uuid| {
            Delivered::new(
                tenant.clone(),
                "privacy",
                "privacy.request_link_requested",
                json!({"link_id": link_id, "subject_id": Uuid::now_v7()}),
            )
        };

        // Giao hai lần cùng một event: một thư, có link.
        let first = event(with_page);
        listener.handle(&first).await.unwrap();
        listener.handle(&first).await.unwrap();
        listener.handle(&event(with_token)).await.unwrap();
        listener.handle(&event(gone)).await.unwrap();
        listener.handle(&event(refused)).await.unwrap();
        // Event khác tên hay sai dạng: bỏ qua, không hỏi `privacy`.
        let other =
            Delivered::new(tenant.clone(), "privacy", "privacy.request_deadline", json!({}));
        listener.handle(&other).await.unwrap();
        let wrong = Delivered::new(
            tenant.clone(),
            "privacy",
            "privacy.request_link_requested",
            json!({"link_id": "x"}),
        );
        listener.handle(&wrong).await.unwrap();
        run_jobs(&app).await;

        let sent = mails_to(&mails, "guest@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails.sent());
        assert_eq!(sent[0].subject, "Your link to your personal data requests");
        assert!(
            sent[0].text.contains("https://app.example/rights?token=r1.secret-a"),
            "{}",
            sent[0].text
        );
        let sent = mails_to(&mails, "khach@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails.sent());
        assert_eq!(sent[0].subject, "Mã để gửi yêu cầu về dữ liệu cá nhân của bạn");
        assert!(sent[0].text.contains("r1.secret-b"), "{}", sent[0].text);
        assert_eq!(mails.sent().len(), 2, "nothing for `gone`: {:?}", mails.sent());
        // Thư đi dạng người nhận riêng tư (nhật ký của `mail` không hiện), khoá `mail` không mang ID lần xin.
        for mail in mails.sent() {
            assert!(mail.private_recipient, "{mail:?}");
            let key = mail.dedupe_key.clone().unwrap_or_default();
            assert!(
                !key.contains(&with_page.to_string()) && !key.contains(&with_token.to_string()),
                "{key}"
            );
        }
        // Không dòng nhật ký gửi nào (bảng, API REST và MCP của người đọc nhật ký): người giữ
        // `notifications.messages.read` lấy `link_id` từ event cũng không dò được địa chỉ nào khớp hồ sơ; bản xuất khách
        // không có địa chỉ hay token để chép.
        let rows = tenant.db().read_latest().find::<crate::entity::Message>().all().await.unwrap();
        assert!(rows.is_empty(), "{rows:?}");
        let (status, page) = super::call(&app, "GET", "/messages?limit=50", "auditor", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["data"], json!([]), "{page}");
        let mcp = app.mcp("auditor").await.unwrap();
        let answer = mcp
            .call_tool(autoxide_testkit::tool("notifications.list_messages", json!({"limit": 50})))
            .await
            .unwrap();
        assert_eq!(answer.structured_content.unwrap()["data"], json!([]));
        // Mỗi lần hỏi đúng khách của event.
        let asked = fake.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 5, "{asked:?}");
        assert!(asked.iter().all(|id| *id == tenant.id()));
    })
    .await
    .unwrap();
}

/// Bảng của `notifications` mà API, event hay bản xuất khách có thể thấy (mọi bảng trừ `notifications_throttle`, không
/// xuất, không API nào đọc): số dòng mỗi bảng.
async fn visible_rows(app: &TestApp) -> Vec<(&'static str, i64)> {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let mut counts = Vec::new();
    for table in [
        "notifications_messages",
        "notifications_inbox",
        "notifications_preferences",
        "notifications_delivery_settings",
        "notifications_push_subscriptions",
        "notifications_device_tokens",
        "notifications_template_drafts",
        "notifications_template_versions",
        "notifications_template_live",
        "notifications_branding",
        "notifications_events",
        "notifications_jobs",
    ] {
        let rows = all_tenants(app.database())
            .read_latest()
            .sql(&format!("SELECT COUNT(*) FROM {table}"))
            .all::<(i64,)>()
            .await
            .unwrap();
        counts.push((table, rows[0].0));
    }
    counts
}

/// Xin link với địa chỉ khớp chủ thể (có thư) và không khớp (`privacy` trả `None`): `notifications` để lại đúng cùng số
/// dòng trên mọi bảng thấy được (nhật ký gửi, hộp thư, outbox, job…) và cùng kết quả API đọc nhật ký — người đọc không
/// phân biệt được hai lần xin.
#[tokio::test]
async fn xin_link_khop_va_khong_khop_de_lai_nhu_nhau() {
    use autoxide_kernel::event::EventHandler;
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let (matched, unknown) = (Uuid::now_v7(), Uuid::now_v7());
        let fake = Arc::new(FakeRequestLinks {
            mails: HashMap::from([(
                matched,
                autoxide_privacy::api::RequestLinkMail::new(
                    "guest@example.com",
                    "en",
                    "r1.secret-a",
                    Timestamp::now(),
                    None,
                ),
            )]),
            asked: Mutex::new(Vec::new()),
        });
        let links: Arc<dyn autoxide_privacy::api::RequestLinks> = fake;
        let listener = listeners::PrivacyRequestLinkListener {
            service: app.api::<NotificationsService>().unwrap(),
            links: autoxide_kernel::module::Later::ready(Some(links)),
        };
        let ask = |link_id: Uuid| {
            Delivered::new(
                tenant.clone(),
                "privacy",
                "privacy.request_link_requested",
                json!({"link_id": link_id}),
            )
        };
        let messages = || async {
            let (status, page) =
                super::call(&app, "GET", "/messages?limit=50", "auditor", None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            page["data"].clone()
        };
        run_jobs(&app).await;
        let before = (visible_rows(&app).await, messages().await);

        listener.handle(&ask(matched)).await.unwrap();
        run_jobs(&app).await;
        assert_eq!(mails_to(&mails, "guest@example.com").len(), 1, "{:?}", mails.sent());
        let after_match = (visible_rows(&app).await, messages().await);

        listener.handle(&ask(unknown)).await.unwrap();
        run_jobs(&app).await;
        let after_unknown = (visible_rows(&app).await, messages().await);

        assert_eq!(before, after_match);
        assert_eq!(after_match, after_unknown);
    })
    .await
    .unwrap();
}
