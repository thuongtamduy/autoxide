//! Loại tin cần đồng ý (`requires_consent`): chưa đồng ý / đã rút / địa chỉ thô / không có `privacy` → `skipped`
//! (`no_consent`); đồng ý → gửi; rút sau khi xếp hàng (cả khi đang gom) → bỏ lúc gửi; tin giao dịch thường và bảo mật
//! không bị chặn; REST và MCP như nhau. Sổ đồng ý là bản giả của trait `privacy::api::Consents` — cả SQLite và
//! Postgres.

use super::*;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_privacy::api::Consents;
use std::sync::Mutex;

const PURPOSE: &str = "marketing.email";

const NEWS: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    template("shop.product_news", "News {code}", "New products {code}.", "News {code}"),
)
.requires_consent(PURPOSE);

/// Mục đích chưa khai ở khách.
const UNDECLARED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    template("shop.survey", "Survey", "Answer our survey.", "Survey"),
)
.requires_consent("research.survey");

/// Sổ đồng ý giả: khách chỉ khai mục đích [`PURPOSE`]; đồng ý theo (khách, người) — chỉ khách mặc định được ghi, nên
/// gọi sai khách thì thấy "chưa đồng ý". `failing`: lỗi tạm thời (database của `privacy` hỏng).
#[derive(Default)]
struct FakeConsents {
    answers: Mutex<HashMap<(TenantId, Uuid), bool>>,
    failing: std::sync::atomic::AtomicBool,
}

impl FakeConsents {
    fn set(&self, user: u128, granted: bool) {
        self.answers.lock().unwrap().insert((DEFAULT_TENANT, Uuid::from_u128(user)), granted);
    }

    fn fail(&self, failing: bool) {
        self.failing.store(failing, std::sync::atomic::Ordering::SeqCst);
    }
}

#[autoxide_kernel::async_trait]
impl Consents for FakeConsents {
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error> {
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::internal("privacy database down"));
        }
        if purpose != PURPOSE {
            return Err(Error::not_found(
                crate::consent::PURPOSE_NOT_FOUND,
                "There is no purpose `{id}`.",
            ));
        }
        Ok(self.answers.lock().unwrap().get(&(tenant.id(), user_id)).copied().unwrap_or(false))
    }

    // Bên giả không có yêu cầu hạn chế nào: đồng ý (hay không) đã nói hết trong `has_consent`.
    async fn is_restricted(
        &self,
        _tenant: &TenantContext,
        _user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error> {
        if purpose != PURPOSE {
            return Err(Error::not_found(
                crate::consent::PURPOSE_NOT_FOUND,
                "There is no purpose `{id}`.",
            ));
        }
        Ok(false)
    }
}

async fn consent_fixture(test: &TestDatabase) -> (Fixture, Arc<FakeConsents>) {
    let consents = Arc::new(FakeConsents::default());
    let fx = fixture_full(test, "20", Some(consents.clone()), true).await;
    fx.notifier.declare(NEWS).unwrap();
    fx.notifier.declare(UNDECLARED).unwrap();
    (fx, consents)
}

fn skipped_no_consent(outcome: &crate::api::Outcome) -> bool {
    outcome.message_ids.is_empty()
        && !outcome.skipped.is_empty()
        && outcome.skipped.iter().all(|skip| skip.reason == SkipReason::NoConsent)
}

async fn make_due(app: &TestApp, kind: &str) {
    let transaction = all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .sql("UPDATE notifications_jobs SET run_at = :now WHERE kind = :kind AND completed_at IS NULL")
        .bind("now", Timestamp::now())
        .bind("kind", kind.to_owned())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn chua_dong_y_thi_bo_qua_dong_y_thi_gui() {
    TestDatabase::run(async |test| {
        let (fx, consents) = consent_fixture(test).await;
        // Im lặng không là đồng ý.
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-1")).await.unwrap();
        assert!(skipped_no_consent(&outcome), "{outcome:?}");
        // Tin giao dịch thường và tin bảo mật không cần đồng ý.
        let shipped =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "ship-1")).await.unwrap();
        assert_eq!(shipped.message_ids.len(), 2, "{shipped:?}");
        let security =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "sign-1")).await.unwrap();
        assert_eq!(security.message_ids.len(), 2, "{security:?}");
        // Địa chỉ email thô: không có tài khoản giữ sổ đồng ý → không gửi.
        let raw = Notification::new(
            NEWS.key(),
            Recipient::Email("bob@example.com".to_owned()),
            json!({"code": "X"}),
            "news-raw",
        );
        let outcome = fx.notifier.notify(DEFAULT_TENANT, raw).await.unwrap();
        assert!(skipped_no_consent(&outcome), "{outcome:?}");
        // Mục đích khách chưa khai: không lỗi, bỏ qua.
        consents.set(2, true);
        let outcome =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&UNDECLARED, "survey-1")).await.unwrap();
        assert!(skipped_no_consent(&outcome), "{outcome:?}");
        // Rút rồi lại đồng ý: tin mới đi.
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-2")).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 2, "{outcome:?}");
        run_jobs(&fx.app).await;
        let subjects: Vec<String> = fx.mails.sent().into_iter().map(|mail| mail.subject).collect();
        assert!(subjects.contains(&"News DH001".to_owned()), "{subjects:?}");
        assert!(!subjects.iter().any(|subject| subject == "Survey"), "{subjects:?}");
        let sent = statuses(&fx.app, "news-2").await;
        assert_eq!(sent["email"].0, "sent");
        assert_eq!(sent["in_app"].0, "sent");
        let skipped = statuses(&fx.app, "news-1").await;
        assert_eq!(skipped["email"], ("skipped".to_owned(), "no_consent".to_owned()));
        assert_eq!(skipped["in_app"], ("skipped".to_owned(), "no_consent".to_owned()));
        // Agent thấy loại nào cần đồng ý.
        let (_, kinds) = call(&fx.app, "GET", "/kinds?limit=200", "alice", None).await;
        let news = kinds["data"].as_array().unwrap().iter().find(|kind| kind["key"] == NEWS.key());
        assert_eq!(news.unwrap()["consent_purpose"], PURPOSE);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rut_dong_y_sau_khi_xep_hang_thi_bo_luc_gui() {
    TestDatabase::run(async |test| {
        let (fx, consents) = consent_fixture(test).await;
        consents.set(2, true);
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-q")).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 2, "{outcome:?}");
        consents.set(2, false);
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        let rows = statuses(&fx.app, "news-q").await;
        assert_eq!(rows["email"], ("skipped".to_owned(), "no_consent".to_owned()));
        assert_eq!(rows["in_app"], ("skipped".to_owned(), "no_consent".to_owned()));
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert!(inbox["data"].as_array().unwrap().is_empty(), "{inbox}");

        // Email đang gom (digest): rút trước lượt gom thì mail tổng hợp bỏ tin đó, tin thường vẫn đi.
        let (status, _) = call(
            &fx.app,
            "PUT",
            "/me/delivery-settings",
            "alice",
            Some(json!({"digest": "hourly"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        consents.set(2, true);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-d")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "ship-d")).await.unwrap();
        assert_eq!(statuses(&fx.app, "news-d").await["email"].0, "batched");
        consents.set(2, false);
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1, "{mails:?}");
        assert_eq!(mails[0].subject, "1 new notifications");
        assert!(!mails[0].text.contains("News"), "{}", mails[0].text);
        assert_eq!(
            statuses(&fx.app, "news-d").await["email"],
            ("skipped".to_owned(), "no_consent".to_owned())
        );
        assert_eq!(statuses(&fx.app, "ship-d").await["email"].0, "sent");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rest_va_mcp_cung_bo_qua_khi_chua_dong_y() {
    TestDatabase::run(async |test| {
        let (fx, _consents) = consent_fixture(test).await;
        let body = json!({"kind": NEWS.key(), "recipient": {"user_id": Uuid::from_u128(2)}, "params": {"code": "R"}, "dedupe_key": "rest-1"});
        let (status, answer) = call(&fx.app, "POST", "/messages", "admin", Some(body)).await;
        assert!(status.is_success(), "{status} {answer}");
        let client = fx.app.mcp("admin").await.unwrap();
        let sent = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_notification",
                json!({"kind": NEWS.key(), "user_id": Uuid::from_u128(2), "params": {"code": "M"}, "dedupe_key": "mcp-1"}),
            ))
            .await
            .unwrap();
        assert_ne!(sent.is_error, Some(true), "{sent:?}");
        assert!(format!("{sent:?}").contains("no_consent"), "{sent:?}");
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty());
        for key in ["rest-1", "mcp-1"] {
            let rows = statuses(&fx.app, key).await;
            assert_eq!(rows["email"], ("skipped".to_owned(), "no_consent".to_owned()), "{key}");
        }
    })
    .await
    .unwrap();
}

/// Máy chủ không chạy `privacy`: không chứng minh được đồng ý nên không gửi; loại bảo mật không được đòi đồng ý.
#[tokio::test]
async fn khong_co_privacy_thi_khong_gui() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.declare(NEWS).unwrap();
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-x")).await.unwrap();
        assert!(skipped_no_consent(&outcome), "{outcome:?}");
        let security = NotificationKind::new(
            Category::Security,
            &[Channel::InApp],
            template("shop.alarm", "Alarm", "Alarm.", "Alarm"),
        )
        .requires_consent(PURPOSE);
        assert!(fx.notifier.declare(security).is_err());
    })
    .await
    .unwrap();
}

/// Email gửi tay của loại cần đồng ý: không nhận cc / bcc (REST và MCP, lỗi gom một lần); tin cũ đã lưu kèm bản sao
/// bị chặn lúc gửi.
#[tokio::test]
async fn email_gui_tay_loai_can_dong_y_khong_co_ban_sao() {
    TestDatabase::run(async |test| {
        let (fx, consents) = consent_fixture(test).await;
        consents.set(2, true);
        let body = json!({"kind": NEWS.key(), "recipient": {"user_id": Uuid::from_u128(2)}, "cc": ["boss@example.com"],
                          "bcc": ["hidden@example.com"], "params": {"code": "C"}, "dedupe_key": "copies-1"});
        let (status, problem) = call(&fx.app, "POST", "/messages/email", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let errors: Vec<(&str, &str)> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["field"].as_str().unwrap(), e["code"].as_str().unwrap()))
            .collect();
        assert_eq!(errors, [("cc", "consent_required"), ("bcc", "consent_required")], "{problem}");
        let admin = fx.app.mcp("admin").await.unwrap();
        let input = json!({"kind": NEWS.key(), "user_id": Uuid::from_u128(2), "cc": ["boss@example.com"], "dedupe_key": "copies-2"});
        let refused = admin
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await;
        let text = format!("{refused:?}");
        assert!(text.contains("consent_required"), "{text}");

        // Không bản sao: gửi được.
        let plain = json!({"kind": NEWS.key(), "recipient": {"user_id": Uuid::from_u128(2)}, "params": {"code": "P"}, "dedupe_key": "plain-1"});
        let (status, answer) = call(&fx.app, "POST", "/messages/email", "admin", Some(plain)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        // Dữ liệu cũ: thêm bản sao vào tin đã lưu (như tin xếp hàng trước luật này) → bỏ lúc gửi.
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        let rows = transaction
            .find::<crate::entity::Message>()
            .filter(crate::entity::Message::DEDUPE_KEY.eq("plain-1".to_owned()))
            .all()
            .await
            .unwrap();
        let mut extras: Value = serde_json::from_str(rows[0].mail_extras.as_deref().unwrap()).unwrap();
        extras["cc"] = json!(["stranger@example.com"]);
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::MAIL_EXTRAS, Some(extras.to_string()))
            .filter(crate::entity::Message::ID.eq(rows[0].id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        assert_eq!(
            statuses(&fx.app, "plain-1").await["email"],
            ("skipped".to_owned(), "no_consent".to_owned())
        );
    })
    .await
    .unwrap();
}

/// Lỗi tạm thời của `privacy` lúc gửi: không gửi, thử lại sau; mail tổng hợp đang thử lại mà đồng ý bị rút thì không gửi.
#[tokio::test]
async fn loi_tam_thoi_thi_thu_lai_mail_tong_hop_hoi_lai_khi_thu_lai() {
    TestDatabase::run(async |test| {
        let (fx, consents) = consent_fixture(test).await;
        consents.set(2, true);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-t")).await.unwrap();
        consents.fail(true);
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty());
        assert_eq!(statuses(&fx.app, "news-t").await["email"].0, "queued");
        consents.fail(false);
        make_due(&fx.app, "notifications.deliver").await;
        run_jobs(&fx.app).await;
        assert_eq!(statuses(&fx.app, "news-t").await["email"].0, "sent");

        // Mail tổng hợp: lần gửi đầu hỏng (mail server), đồng ý bị rút, lần thử lại không gửi.
        let (status, _) = call(
            &fx.app,
            "PUT",
            "/me/delivery-settings",
            "alice",
            Some(json!({"digest": "hourly"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-r")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "ship-r")).await.unwrap();
        fx.flaky.fail(true);
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        let before = fx.mails.sent().len();
        consents.set(2, false);
        fx.flaky.fail(false);
        make_due(&fx.app, "notifications.deliver").await;
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), before, "{:?}", fx.mails.sent());
        let (_, page) = call(&fx.app, "GET", "/messages?limit=200", "admin", None).await;
        let digest = page["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "notifications.digest")
            .cloned()
            .unwrap();
        assert_eq!(digest["status"], "skipped", "{digest}");
        assert_eq!(digest["skip_reason"], "no_consent", "{digest}");
    })
    .await
    .unwrap();
}

/// Đồng ý được hỏi đúng khách gửi tin: người đã đồng ý ở khách mặc định vẫn là "chưa đồng ý" ở khách khác.
#[tokio::test]
async fn dong_y_theo_dung_khach() {
    TestDatabase::run(async |test| {
        let (fx, consents) = consent_fixture(test).await;
        consents.set(2, true);
        let other = fx.app.tenant("other").await.unwrap();
        let outcome = fx.notifier.notify(other.id(), to_alice(&NEWS, "news-o")).await.unwrap();
        assert!(skipped_no_consent(&outcome), "{outcome:?}");
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&NEWS, "news-o")).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 2, "{outcome:?}");
    })
    .await
    .unwrap();
}
