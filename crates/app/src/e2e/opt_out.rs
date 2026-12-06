//! Tin xác nhận khi người nhận từ chối quảng cáo (NĐ 91/2020/NĐ-CP Điều 16 và 20 khoản 3–4) trên chương trình thật:
//! sổ đồng ý của `compliance` → event → `notifications` gửi MỘT tin cùng kênh, không quảng cáo, nêu hai mốc thời gian;
//! không gửi cho đồng ý không phải quảng cáo; rút lặp lại / event giao lại không gửi trùng; rút qua bản tin
//! (`newsletter`) cũng chỉ một thư. Chạy trên cả SQLite và Postgres.

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_compliance::api::{ConsentEvidence, ConsentKey, ConsentLedger, ConsentSubject};
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeMailer, FakeSmsSender, TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

struct Fixture {
    app: TestApp,
    mails: Arc<FakeMailer>,
    sms: Arc<FakeSmsSender>,
    ledger: Arc<dyn ConsentLedger>,
}

async fn fixture(test: &TestDatabase) -> Fixture {
    let mails = Arc::new(FakeMailer::new());
    let sms = Arc::new(FakeSmsSender::new());
    let mailer: Arc<dyn Mailer> = mails.clone();
    let sender: Arc<dyn SmsSender> = sms.clone();
    let mut builder = TestApp::builder(test)
        .provide::<dyn Mailer>(mailer)
        .provide::<dyn SmsSender>(sender)
        .user("ops", 1, &["newsletter.manage", "newsletter.read"]);
    // Module `mail` và bộ nối `esms` thật cũng công bố `dyn Mailer` / `dyn SmsSender` (một hợp đồng chỉ có một bên
    // cung cấp): không nạp ở đây, để dùng bản giả đọc được nội dung đã gửi.
    for module in crate::modules::all()
        .into_iter()
        .filter(|module| !["esms", "mail"].contains(&module.manifest().name()))
    {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    let ledger = app.api::<dyn ConsentLedger>().unwrap();
    Fixture { app, mails, sms, ledger }
}

/// Chạy job và phát event tới khi hết việc.
async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..8 {
        let jobs = worker.run_once().await.unwrap();
        let mut events = 0;
        while let sent @ 1.. = dispatcher.run_once().await.unwrap() {
            events += sent;
        }
        if jobs == 0 && events == 0 {
            break;
        }
    }
}

async fn grant(fx: &Fixture, subject: &ConsentSubject, key: &ConsentKey, reference: &str) {
    let evidence = ConsentEvidence::new("Send me offers", "1", "web_form");
    fx.ledger
        .grant(DEFAULT_TENANT, subject.clone(), key.clone(), evidence, reference)
        .await
        .unwrap();
}

#[tokio::test]
async fn tu_choi_quang_cao_qua_email_gui_dung_mot_thu_xac_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let subject = ConsentSubject::Email("reader@example.com".to_owned());
        let key = ConsentKey::new("marketing", "", "email");
        grant(&fx, &subject, &key, "e2e:grant").await;
        settle(&fx.app).await;
        assert!(fx.mails.to("reader@example.com").is_empty(), "đồng ý không sinh thư");

        fx.ledger
            .withdraw(DEFAULT_TENANT, subject.clone(), key.clone(), "web", "e2e:withdraw-1")
            .await
            .unwrap();
        settle(&fx.app).await;
        let mails = fx.mails.to("reader@example.com");
        assert_eq!(mails.len(), 1, "{mails:?}");
        let mail = &mails[0];
        // Có hai mốc thời gian (lúc nhận, lúc ngừng gửi) và không có nhãn, link huỷ hay chân thư quảng cáo.
        assert!(mail.text.contains("received your request"), "{}", mail.text);
        assert!(mail.text.contains("stopped sending them from"), "{}", mail.text);
        assert!(mail.text.contains("UTC+"), "{}", mail.text);
        assert!(
            !mail.subject.contains("[QC]") && !mail.subject.contains("[AD]"),
            "{}",
            mail.subject
        );
        assert!(mail.headers.iter().all(|(name, _)| name != "List-Unsubscribe"), "{mail:?}");
        assert!(
            !mail.text.contains("Opt out") && !mail.text.contains("unsubscribe"),
            "{}",
            mail.text
        );

        // Rút lại lần nữa (yêu cầu mới, cùng khung 10 phút): vẫn chỉ một thư.
        grant(&fx, &subject, &key, "e2e:grant-2").await;
        fx.ledger.withdraw(DEFAULT_TENANT, subject, key, "web", "e2e:withdraw-2").await.unwrap();
        settle(&fx.app).await;
        assert_eq!(fx.mails.to("reader@example.com").len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_y_khong_phai_quang_cao_thi_khong_gui_xac_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let subject = ConsentSubject::Email("reader@example.com".to_owned());
        let key = ConsentKey::new("analytics", "", "email");
        grant(&fx, &subject, &key, "e2e:grant").await;
        fx.ledger.withdraw(DEFAULT_TENANT, subject, key, "web", "e2e:withdraw").await.unwrap();
        // Kênh không phải email / SMS (đẩy): cũng không gửi.
        let device = ConsentSubject::Email("pusher@example.com".to_owned());
        let push = ConsentKey::new("marketing", "", "push");
        grant(&fx, &device, &push, "e2e:grant-push").await;
        fx.ledger.withdraw(DEFAULT_TENANT, device, push, "web", "e2e:withdraw-push").await.unwrap();
        settle(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        assert!(fx.sms.sent.lock().unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_choi_quang_cao_qua_sms_gui_dung_mot_tin_xac_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let subject = ConsentSubject::Phone("+84912345678".to_owned());
        let key = ConsentKey::new("marketing", "", "sms");
        grant(&fx, &subject, &key, "e2e:grant").await;
        fx.ledger
            .withdraw(DEFAULT_TENANT, subject, key, "sms_reply", "e2e:withdraw")
            .await
            .unwrap();
        settle(&fx.app).await;
        settle(&fx.app).await;
        let sent = fx.sms.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "{sent:?}");
        // Tin giao dịch: không nhãn `[QC]`, không dòng từ chối, không link.
        assert!(sent[0].text.contains("not advertising"), "{}", sent[0].text);
        assert!(
            !sent[0].text.contains("[QC]") && !sent[0].text.contains("http"),
            "{}",
            sent[0].text
        );
        assert!(fx.mails.sent().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn huy_ban_tin_qua_so_dong_y_chi_mot_thu_xac_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let mut lists = Vec::new();
        for key in ["weekly", "offers"] {
            let body = json!({"key": key, "name": {"en": key}, "double_opt_in": false});
            let answer = fx.app.request(Method::POST, "/api/v1/newsletter/lists").token("ops").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED);
            lists.push(answer.json()["data"]["id"].as_str().unwrap().to_owned());
        }
        let import = json!({"subscribers": [{"email": "reader@example.com"}], "list_ids": lists, "consent_source": "shop", "consent_text": "Gửi tôi bản tin.", "consent_version": "1"});
        let answer = fx.app.request(Method::POST, "/api/v1/newsletter/subscribers/import").token("ops").json(import).send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
        settle(&fx.app).await;
        assert!(fx.mails.to("reader@example.com").is_empty());

        // Rút mọi quảng cáo qua email: cả hai danh sách bị huỷ nhưng người nhận chỉ nhận một thư xác nhận.
        let subject = ConsentSubject::Email("reader@example.com".to_owned());
        for list in &lists {
            let key = ConsentKey::new("marketing", format!("newsletter.list:{list}"), "email");
            fx.ledger.withdraw(DEFAULT_TENANT, subject.clone(), key, "unsubscribe_link", &format!("e2e:{}", Uuid::now_v7())).await.unwrap();
        }
        settle(&fx.app).await;
        let mails = fx.mails.to("reader@example.com");
        assert_eq!(mails.len(), 1, "{mails:?}");
        assert!(mails[0].text.contains("received your request"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rut_dong_y_chua_tung_cap_thi_khong_gui_xac_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        // Không có "yêu cầu của bạn" để xác nhận: chưa từng đồng ý (nhập sai, quản trị viên huỷ).
        let subject = ConsentSubject::Email("stranger@example.com".to_owned());
        let key = ConsentKey::new("marketing", "", "email");
        fx.ledger.withdraw(DEFAULT_TENANT, subject, key, "web", "e2e:never-granted").await.unwrap();
        settle(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn event_giao_lai_van_chi_mot_thu_xac_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let subject = ConsentSubject::Email("reader@example.com".to_owned());
        let key = ConsentKey::new("marketing", "", "email");
        grant(&fx, &subject, &key, "e2e:grant").await;
        fx.ledger.withdraw(DEFAULT_TENANT, subject, key, "web", "e2e:withdraw").await.unwrap();
        settle(&fx.app).await;
        assert_eq!(fx.mails.to("reader@example.com").len(), 1);

        // Giả lập giao lại: đặt mọi lượt giao về chưa giao rồi chạy lại.
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .sql("UPDATE kernel_event_deliveries SET delivered_at = NULL, next_attempt_at = created_at")
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        settle(&fx.app).await;
        assert_eq!(fx.mails.to("reader@example.com").len(), 1, "giao lại không gửi trùng");
    })
    .await
    .unwrap();
}
