//! Tin đang chờ gửi: tắt loại tin thì không gửi nữa (kể cả tin đang gom), tin bảo mật vẫn gửi; mã tham chiếu dài của nhà cung
//! cấp không làm gửi lặp; tin quá hạn lưu không gửi lại được; thông báo nền tảng tới khách lỗi tạm được gửi lại riêng; gỡ mẫu theo
//! phiên bản. Chạy trên SQLite và Postgres.

use super::schedule::make_due;
use super::*;

use std::sync::atomic::{AtomicU32, Ordering};

use crate::entity::Message;

const ALICE: Uuid = Uuid::from_u128(2);

async fn turn_off(app: &TestApp, target: &str, channel: &str) {
    let body = json!({"items": [{"target": target, "channel": channel, "enabled": false}]});
    let (status, answer) = call(app, "PUT", "/me/preferences", "alice", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[tokio::test]
async fn tat_loai_tin_thi_tin_dang_cho_khong_gui_tin_bao_mat_van_gui() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "w-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "w-2")).await.unwrap();
        // Tắt cả nhóm giao dịch trên email (tin bảo mật không theo tuỳ chọn), sau khi tin đã xếp hàng.
        turn_off(&fx.app, "category:transactional", "email").await;
        run_jobs(&fx.app).await;
        let shipped = statuses(&fx.app, "w-1").await;
        assert_eq!(shipped["email"], ("skipped".to_owned(), "preference_off".to_owned()));
        assert_eq!(shipped["in_app"].0, "sent", "only the channel turned off stops");
        assert_eq!(statuses(&fx.app, "w-2").await["email"].0, "sent");
        let subjects: Vec<String> = fx.mails.sent().into_iter().map(|mail| mail.subject).collect();
        assert_eq!(subjects, ["New sign-in"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_loai_tin_thi_khong_vao_mail_tong_hop() {
    const RESTOCKED: NotificationKind = NotificationKind::new(
        Category::Transactional,
        &[Channel::Email],
        template("shop.restocked", "Back in stock", "It is back.", "Back"),
    );
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.declare(RESTOCKED).unwrap();
        let digest = Some(json!({"digest": "hourly"}));
        let (status, _) = call(&fx.app, "PUT", "/me/delivery-settings", "alice", digest).await;
        assert_eq!(status, StatusCode::OK);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "g-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&RESTOCKED, "g-2")).await.unwrap();
        turn_off(&fx.app, "kind:shop.order_shipped", "email").await;
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1, "{mails:?}");
        assert!(mails[0].text.contains("Back in stock"), "{}", mails[0].text);
        assert!(!mails[0].text.contains("DH001"), "{}", mails[0].text);
        assert_eq!(statuses(&fx.app, "g-1").await["email"].1, "preference_off");
        assert_eq!(statuses(&fx.app, "g-2").await["email"].0, "sent");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tin_cho_gom_qua_han_luu_khong_vao_mail_tong_hop() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let digest = Some(json!({"digest": "hourly"}));
        let (status, _) = call(&fx.app, "PUT", "/me/delivery-settings", "alice", digest).await;
        assert_eq!(status, StatusCode::OK);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "old-1")).await.unwrap();
        let transaction = fx.app.default_tenant().db().begin_write().await.unwrap();
        let old = Timestamp::now() - Span::from_days(91);
        transaction.update::<Message>().set(Message::CREATED_AT, old).exec().await.unwrap();
        transaction.commit().await.unwrap();
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        assert_eq!(statuses(&fx.app, "old-1").await["email"].0, "failed");
    })
    .await
    .unwrap();
}

/// Bên gửi web push giả trả mã tham chiếu rất dài (như URL `Location` của dịch vụ đẩy), đếm số lần gửi.
#[derive(Default)]
struct LongReference(AtomicU32);

#[autoxide_kernel::async_trait]
impl WebPushSender for LongReference {
    fn provider(&self) -> &'static str {
        "long"
    }

    fn public_key(&self) -> String {
        "key".to_owned()
    }

    async fn send(
        &self,
        _: TenantId,
        _: &autoxide_kernel::unstable::push::WebPushSubscription,
        _: &autoxide_kernel::unstable::push::PushContent,
    ) -> Result<autoxide_kernel::unstable::push::PushDelivery, Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let provider_reference = format!("https://push.example/m/\0{}", "đ".repeat(400));
        Ok(autoxide_kernel::unstable::push::PushDelivery::Sent { provider_reference })
    }
}

#[tokio::test]
async fn ma_tham_chieu_dai_khong_gui_lap() {
    TestDatabase::run(async |test| {
        let sender = Arc::new(LongReference::default());
        let people: Arc<dyn Users> =
            Arc::new(People(HashMap::from([(ALICE, user(2, "alice@example.com"))])));
        let app = TestApp::builder(test)
            .user("alice", 2, &[])
            .user("admin", 1, ADMIN_PERMISSIONS)
            .provide::<dyn Users>(people)
            .provide::<dyn WebPushSender>(sender.clone() as Arc<dyn WebPushSender>)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(PUSHED).unwrap();
        let body = json!({"endpoint": "https://fcm.googleapis.com/a",
                          "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
        let (status, _) = call(&app, "POST", "/me/push-subscriptions", "alice", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
        notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "long-1")).await.unwrap();
        for _ in 0..3 {
            run_jobs(&app).await;
            make_due(&app, "notifications.deliver").await;
        }
        assert_eq!(sender.0.load(Ordering::SeqCst), 1);
        let rows = app.default_tenant().db().read_latest().find::<Message>().all().await.unwrap();
        let row = rows.iter().find(|row| row.channel == "web_push").unwrap();
        assert_eq!(row.status, "sent");
        let kept = row.provider_reference.as_deref().unwrap();
        assert_eq!(kept.chars().count(), 200);
        assert!(kept.starts_with("https://push.example/m/đ") && kept.contains('#'), "{kept}");
    })
    .await
    .unwrap();
}

#[test]
fn ma_tham_chieu_vua_cot_thi_giu_nguyen() {
    use crate::delivery::stored_reference;
    assert_eq!(stored_reference("a".repeat(200)), "a".repeat(200));
    let (one, two) = (stored_reference("a".repeat(201)), stored_reference("a".repeat(202)));
    assert_eq!((one.len(), two.len()), (200, 200));
    assert_ne!(one, two, "two long references stay apart");
}

#[tokio::test]
async fn tin_qua_han_luu_khong_gui_lai_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.flaky.fail(true);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "old-1")).await.unwrap();
        let tenant = fx.app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let old = Timestamp::now() - Span::from_days(91);
        transaction.update::<Message>().set(Message::CREATED_AT, old).exec().await.unwrap();
        transaction
            .update::<Message>()
            .set(Message::STATUS, "failed".to_owned())
            .filter(Message::CHANNEL.eq("email".to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let rows = tenant.db().read_latest().find::<Message>().all().await.unwrap();
        let id = rows.iter().find(|row| row.channel == "email").unwrap().id;
        let (status, problem) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "notifications.message_expired");
        // Tin còn chờ mà đã quá hạn (worker dừng lâu): không gửi ra một tin rỗng.
        assert!(
            rows.iter().any(|row| row.channel == "in_app" && row.status == "queued"),
            "{rows:?}"
        );
        run_jobs(&fx.app).await;
        let rows = tenant.db().read_latest().find::<Message>().all().await.unwrap();
        let row = rows.iter().find(|row| row.channel == "in_app").unwrap();
        let ended = (row.status.as_str(), row.error_code.as_deref());
        assert_eq!(ended, ("failed", Some("message_expired")));
        assert_eq!(
            tenant.db().read_latest().find::<crate::entity::Inbox>().count().await.unwrap(),
            0
        );
    })
    .await
    .unwrap();
}

/// Quản trị viên giả của nhiều khách: khách `broken` lỗi tạm cho tới khi được sửa.
struct Tenants {
    broken: std::sync::Mutex<Option<TenantId>>,
}

#[autoxide_kernel::async_trait]
impl Users for Tenants {
    async fn find(&self, _: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        Ok((id != Uuid::from_u128(9)).then(|| user(id.as_u128(), "admin@example.com")))
    }
}

#[autoxide_kernel::async_trait]
impl TenantAdmins for Tenants {
    async fn admins(&self, tenant: &TenantContext) -> Result<Vec<User>, Error> {
        if *self.broken.lock().unwrap() == Some(tenant.id()) {
            return Err(Error::internal("tenant database down"));
        }
        // Người đầu vừa bị xoá sau khi đọc danh sách (`Users::find` không thấy): những người sau vẫn phải nhận.
        let gone = user(9, "gone@example.com");
        Ok(vec![gone, user(1, "admin@example.com"), user(2, "admin2@example.com")])
    }
}

#[tokio::test]
async fn thong_bao_nen_tang_gui_lai_rieng_cho_khach_loi_tam() {
    TestDatabase::run(async |test| {
        let tenants = Arc::new(Tenants { broken: std::sync::Mutex::new(None) });
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .tenant("three")
            .tenant("four")
            .user("staff", 3, &["notifications.platform_notices.send"])
            .provide::<dyn Users>(tenants.clone() as Arc<dyn Users>)
            .provide::<dyn TenantAdmins>(tenants.clone() as Arc<dyn TenantAdmins>)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        run_jobs(&app).await;
        let (one, two) = (app.tenant("one").await.unwrap(), app.tenant("two").await.unwrap());
        *tenants.broken.lock().unwrap() = Some(one.id());
        // `three` đang bảo trì lúc phát: nhận sau; `four` tạm khoá: không nhận, không thử lại mãi.
        let three = app.tenant("three").await.unwrap();
        let four = app.tenant("four").await.unwrap();
        let set_status = async |tenant: &TenantContext, status: &str| {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            let transaction = all_tenants(app.database()).begin_write().await.unwrap();
            let sql = "UPDATE kernel_tenants SET status = :status WHERE id = :id";
            let update = transaction.sql(sql).bind("status", status.to_owned());
            assert_eq!(update.bind("id", tenant.id().as_uuid()).execute().await.unwrap(), 1);
            transaction.commit().await.unwrap();
            app.registry().invalidate(tenant.id());
        };
        set_status(&three, "maintenance").await;
        set_status(&four, "suspended").await;
        let received = async |tenant: &TenantContext| {
            let read = tenant.db().read_latest();
            read.find::<crate::entity::Inbox>().count().await.unwrap()
        };
        let notice = json!({"category": "security", "title": "Maintenance", "body": "Sunday."});
        let (status, _) = call(&app, "POST", "/platform-notices", "staff", Some(notice)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        run_jobs(&app).await;
        assert_eq!((received(&one).await, received(&two).await), (0, 2));
        // Lượt chung chạy lại (worker chết sau khi ghi): không xếp thêm job, không ai nhận hai lần.
        let requeue = "UPDATE notifications_jobs SET completed_at = NULL, claimed_by = NULL, \
                       claimed_until = NULL WHERE kind = 'notifications.platform_notice'";
        {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            let transaction = all_tenants(app.database()).begin_write().await.unwrap();
            assert_eq!(transaction.sql(requeue).execute().await.unwrap(), 1);
            transaction.commit().await.unwrap();
        }
        run_jobs(&app).await;
        assert_eq!((received(&one).await, received(&two).await), (0, 2));
        // Khách hết lỗi: đúng một job của riêng nó gửi tới mọi quản trị viên.
        assert_eq!((received(&three).await, received(&four).await), (0, 0));
        *tenants.broken.lock().unwrap() = None;
        set_status(&three, "active").await;
        set_status(&four, "active").await;
        for _ in 0..2 {
            make_due(&app, "notifications.platform_notice_tenant").await;
            run_jobs(&app).await;
        }
        assert_eq!((received(&one).await, received(&two).await), (2, 2));
        assert_eq!((received(&three).await, received(&four).await), (2, 0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_nhap_va_go_mau_theo_phien_ban() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        const PATH: &str = "/api/v1/notifications/templates/shop.order_shipped/email/vi";
        let app = &fx.app;
        let delete = async |what: &str, tag: Option<&str>| {
            let mut request = app.delete(&format!("{PATH}/{what}")).token("admin");
            if let Some(tag) = tag {
                request = request.header("if-match", tag);
            }
            let answer = request.send().await.unwrap();
            let code = if answer.body().is_empty() { Value::Null } else { answer.json()["code"].clone() };
            (answer.status_code().as_u16(), code)
        };
        let save = async |subject: &str| {
            let body = json!({"subject": subject, "body_text": "x"});
            let request = app.request(Method::PUT, &format!("{PATH}/draft")).token("admin").json(body);
            let answer = request.send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            answer.header("etag").to_owned()
        };
        let changed = (412, json!("precondition_failed"));

        // Nháp: phiên bản cũ thì giữ nháp; đúng phiên bản (đọc bằng GET) thì bỏ; không còn nháp thì 404 dù có `If-Match`.
        let first = save("one").await;
        let second = save("two").await;
        assert_ne!(first, second);
        assert_eq!(delete("draft", Some(&first)).await, changed);
        let read = app.get(&format!("{PATH}/draft")).token("admin").send().await.unwrap();
        assert_eq!(read.json()["data"]["subject"], "two");
        assert_eq!(read.header("etag"), second);
        assert_eq!(format!("\"{}\"", read.json()["data"]["version"].as_str().unwrap()), second);
        assert_eq!(delete("draft", Some(&second)).await.0, 204);
        assert_eq!(delete("draft", Some(&second)).await.0, 404);

        // Bản đang dùng: người khác vừa xuất bản bản mới thì không gỡ nhầm bản đó.
        let publish = async || {
            let answer = app.post(&format!("{PATH}/publish")).token("admin").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.json()["data"]["live_etag"], json!(answer.header("etag")));
            answer.header("etag").to_owned()
        };
        save("v1").await;
        let one = publish().await;
        save("v2").await;
        publish().await;
        assert_eq!(delete("published", Some(&one)).await, changed);
        let list = app.get(&format!("{PATH}/versions")).token("admin").send().await.unwrap().json();
        let live = list["data"][0]["live_etag"].as_str().unwrap().to_owned();
        assert_eq!((&list["data"][0]["live"], &list["data"][1]["live_etag"]), (&json!(true), &Value::Null));
        assert_eq!(delete("published", Some(&live)).await.0, 204);
        assert_eq!(delete("published", Some(&live)).await.0, 404);

        // Tool MCP cùng cách kiểm.
        let stale = save("three").await;
        save("four").await;
        let mcp = app.mcp("admin").await.unwrap();
        let input = |version: &str| {
            json!({"kind": "shop.order_shipped", "channel": "email", "locale": "vi", "version": version})
        };
        let name = "notifications.delete_notification_template_draft";
        let refused = mcp.call_tool(autoxide_testkit::tool(name, input(&stale))).await;
        assert!(format!("{refused:?}").contains("precondition_failed"), "{refused:?}");
        let read = app.get(&format!("{PATH}/draft")).token("admin").send().await.unwrap().json();
        let version = read["data"]["version"].as_str().unwrap();
        let done = mcp.call_tool(autoxide_testkit::tool(name, input(version))).await.unwrap();
        assert_ne!(done.is_error, Some(true), "{done:?}");
        assert_eq!(delete("draft", None).await.0, 404);
    })
    .await
    .unwrap();
}
