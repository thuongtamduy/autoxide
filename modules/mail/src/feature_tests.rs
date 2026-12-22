//! Test phần nâng cao của `mail` trên database gate đang chọn: phản hồi của nhà cung cấp (dội cứng, khiếu nại),
//! chặn tay kèm lý do, gửi thử (giới hạn mỗi giờ), và tool MCP dùng chung service với REST.

use std::path::PathBuf;

use autoxide_kernel::database::Database;
use autoxide_kernel::mail::{Mail, Mailer};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use crate::api::{Feedback, FeedbackKind, MailFeedback};

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-feature-{}", uuid::Uuid::now_v7())))
    }

    /// Nội dung các thư đã ghi ra file.
    fn mails(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.0) else { return Vec::new() };
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const ALL: &[&str] =
    &["mail.bounces.read", "mail.bounces.manage", "mail.feedback.write", "mail.test"];

async fn app(test: &TestDatabase, outbox: &Outbox) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
        .tenant("a")
        .tenant("b")
        .user_in("a", "admin-a", 1, ALL)
        .user_in("b", "admin-b", 2, ALL)
        .user_in("a", "reader-a", 3, &["mail.bounces.read"])
        .user("platform", 4, &["kernel.tenants.manage", "kernel.tenants.read"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Chạy job tới khi hết việc.
async fn drain(app: &TestApp) {
    for _ in 0..10 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
}

async fn events(database: &Database) -> Vec<String> {
    let sql = "SELECT name FROM mail_events ORDER BY id";
    let rows: Vec<(String,)> =
        autoxide_testkit::all_tenants(database).read_latest().sql(sql).all().await.unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

/// Bản ghi của `email` ở khách của `who`, qua REST.
async fn record(app: &TestApp, who: &str, email: &str) -> Value {
    let listed = app.get(&format!("/api/v1/mail/bounces?email={email}")).token(who).send();
    let listed = listed.await.unwrap();
    assert_eq!(listed.status_code(), StatusCode::OK, "{}", listed.text());
    listed.json()["data"].get(0).cloned().unwrap_or(Value::Null)
}

#[tokio::test]
async fn khieu_nai_chan_ngay_doi_cung_tu_nha_cung_cap_tinh_nhu_luc_gui() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let feedback = |who: &'static str, body: Value| {
            app.post("/api/v1/mail/feedback").token(who).json(body).send()
        };
        // Khiếu nại spam: chặn ngay, lý do `complaint`.
        let first =
            feedback("admin-a", json!({"email": "Ada <Ada@Example.com>", "kind": "complaint"}));
        let first = first.await.unwrap();
        assert_eq!(first.status_code(), StatusCode::OK, "{}", first.text());
        assert_eq!(first.json()["data"]["suppressed"], json!(true));
        // Nhà cung cấp gửi lại cùng phản hồi: không chặn lần hai, không event thứ hai.
        let again = feedback("admin-a", json!({"email": "ada@example.com", "kind": "complaint"}));
        assert_eq!(again.await.unwrap().json()["data"]["suppressed"], json!(false));
        let ada = record(&app, "admin-a", "ada@example.com").await;
        assert_eq!(
            (
                &ada["suppressed_reason"],
                &ada["complaints"],
                &ada["last_code"],
                &ada["hard_bounces"]
            ),
            (&json!("complaint"), &json!(2), &Value::Null, &json!(0))
        );
        assert_eq!(events(app.database()).await, ["mail.address_suppressed"]);

        // Cách ly khách: khách B không thấy, thư của B tới cùng địa chỉ vẫn đi.
        assert_eq!(record(&app, "admin-b", "ada@example.com").await, Value::Null);
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&a, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();
        mailer.send(&b, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.mails().len(), 1, "only tenant B's mail is sent");

        // Dội cứng báo qua trait (bộ nối trong process), ngưỡng mặc định 3: một lần chưa chặn, mã giữ để đọc.
        let feedback_api = app.api::<dyn MailFeedback>().unwrap();
        let outcome = feedback_api
            .record(
                &a,
                Feedback::new("ghost@example.com", FeedbackKind::HardBounce).code("550 5.1.1"),
            )
            .await
            .unwrap();
        assert!(!outcome.suppressed);
        let ghost = record(&app, "admin-a", "ghost@example.com").await;
        assert_eq!(
            (&ghost["hard_bounces"], &ghost["strikes"], &ghost["last_code"], &ghost["suppressed"]),
            (&json!(1), &json!(1), &json!("550 5.1.1"), &json!(false))
        );
        let bad = feedback_api.record(&a, Feedback::new("nope", FeedbackKind::Complaint)).await;
        assert_eq!(bad.unwrap_err().code(), "validation_failed");

        // Quyền và đầu vào.
        let denied = feedback("reader-a", json!({"email": "x@example.com", "kind": "complaint"}));
        assert_eq!(denied.await.unwrap().status_code(), StatusCode::FORBIDDEN);
        let invalid =
            feedback("admin-a", json!({"email": "x", "kind": "complaint"})).await.unwrap();
        assert_eq!(invalid.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", invalid.text());
        assert_eq!(invalid.json()["errors"][0]["field"], json!("email"));
        let unknown = feedback("admin-a", json!({"email": "x@example.com", "kind": "soft_bounce"}));
        assert_eq!(unknown.await.unwrap().status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chan_tay_giu_ly_do_go_chan_xoa_ly_do_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let suppress = |who: &'static str, email: &'static str| {
            app.post("/api/v1/mail/bounces/suppress")
                .token(who)
                .json(json!({"email": email}))
                .send()
        };
        let made = suppress("admin-a", "Bob@Example.com").await.unwrap();
        assert_eq!(made.status_code(), StatusCode::OK, "{}", made.text());
        let made = made.json();
        assert_eq!(
            (&made["data"]["email"], &made["data"]["suppressed_reason"]),
            (&json!("bob@example.com"), &json!("manual"))
        );
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        // Thư tới địa chỉ chặn tay không đi.
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&a, Mail::new("bob@example.com", "Hi", "Hello")).await.unwrap();
        drain(&app).await;
        assert!(outbox.mails().is_empty());

        // Khiếu nại sau đó không đổi lý do chặn đã có; gọi chặn lại cũng không.
        let mcp = app.mcp("admin-a").await.unwrap();
        let api = app.api::<dyn MailFeedback>().unwrap();
        api.record(&a, Feedback::new("bob@example.com", FeedbackKind::Complaint)).await.unwrap();
        let again = mcp
            .call_tool(tool("mail.suppress_mail_address", json!({"email": "bob@example.com"})))
            .await
            .unwrap();
        let again = again.structured_content.unwrap();
        assert_eq!(
            (
                &again["data"]["id"],
                &again["data"]["suppressed_reason"],
                &again["data"]["complaints"]
            ),
            (&json!(id), &json!("manual"), &json!(1))
        );
        assert_eq!(events(app.database()).await, ["mail.address_suppressed"]);

        // Đọc qua MCP như REST.
        let listed =
            mcp.call_tool(tool("mail.list_mail_bounces", json!({"suppressed": true}))).await;
        let listed = listed.unwrap().structured_content.unwrap();
        assert_eq!(listed["data"][0]["id"], json!(id));
        assert!(listed["pagination"].is_object(), "{listed}");
        let got = mcp.call_tool(tool("mail.get_mail_bounce", json!({"id": id}))).await.unwrap();
        assert_eq!(got.structured_content.unwrap()["data"]["email"], json!("bob@example.com"));
        let stats = mcp.call_tool(tool("mail.get_mail_bounce_stats", json!({}))).await.unwrap();
        assert_eq!(stats.structured_content.unwrap()["data"]["suppressed"], json!(1));

        // Gỡ chặn qua MCP: lý do về null, event gỡ chặn.
        let released = mcp.call_tool(tool("mail.release_mail_bounce", json!({"id": id}))).await;
        let released = released.unwrap().structured_content.unwrap();
        assert_eq!(
            (&released["data"]["suppressed"], &released["data"]["suppressed_reason"]),
            (&json!(false), &Value::Null)
        );
        assert_eq!(
            events(app.database()).await,
            ["mail.address_suppressed", "mail.suppression_released"]
        );

        // Khách khác không gỡ / xoá được; người chỉ đọc không chặn được.
        let foreign = app.mcp("admin-b").await.unwrap();
        let foreign = foreign.call_tool(tool("mail.delete_mail_bounce", json!({"id": id}))).await;
        let foreign = foreign.unwrap();
        assert_eq!(foreign.is_error, Some(true));
        assert_eq!(foreign.structured_content.unwrap()["code"], json!("mail.bounce_not_found"));
        let reader = suppress("reader-a", "eve@example.com").await.unwrap();
        assert_eq!(reader.status_code(), StatusCode::FORBIDDEN);
        let invalid = suppress("admin-a", "not-an-address").await.unwrap();
        assert_eq!(invalid.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let deleted = mcp.call_tool(tool("mail.delete_mail_bounce", json!({"id": id}))).await;
        assert_eq!(deleted.unwrap().is_error, Some(false));
        assert_eq!(record(&app, "admin-a", "bob@example.com").await, Value::Null);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_thu_qua_duong_that_theo_ngon_ngu_co_gioi_han() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let send = |who: &'static str, to: &'static str| {
            app.post("/api/v1/mail/test")
                .token(who)
                .header("accept-language", "vi")
                .json(json!({"to": to}))
                .send()
        };
        let queued = send("admin-a", "ops@example.com").await.unwrap();
        assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.text());
        drain(&app).await;
        let mails = outbox.mails();
        assert_eq!(mails.len(), 1);
        assert!(mails[0].contains("To: ops@example.com"), "{}", mails[0]);
        assert!(mails[0].contains("Auto-Submitted: auto-generated"), "{}", mails[0]);
        // Tiêu đề tiếng Việt (mã hoá RFC 2047 trong file `.eml`).
        assert!(!mails[0].contains("Subject: Test mail"), "{}", mails[0]);

        let mcp = app.mcp("admin-a").await.unwrap();
        let by_tool = mcp.call_tool(tool("mail.send_test_mail", json!({"to": "ops@example.com"})));
        let by_tool = by_tool.await.unwrap();
        assert_eq!(by_tool.is_error, Some(false));
        drain(&app).await;
        assert!(outbox.mails().iter().any(|mail| mail.contains("Subject: Test mail")));

        // Quyền, địa chỉ sai (không tốn lượt), giới hạn mỗi giờ theo khách.
        let denied = send("reader-a", "ops@example.com").await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let invalid = send("admin-a", "nope").await.unwrap();
        assert_eq!(invalid.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        for _ in 2..crate::test_send::PER_HOUR {
            let ok = send("admin-a", "ops@example.com").await.unwrap();
            assert_eq!(ok.status_code(), StatusCode::ACCEPTED);
        }
        let limited = send("admin-a", "ops@example.com").await.unwrap();
        assert_eq!(limited.status_code(), StatusCode::TOO_MANY_REQUESTS, "{}", limited.text());
        assert_eq!(limited.json()["code"], json!("mail.test_throttled"));
        assert!(!limited.header("retry-after").is_empty());
        // Khách khác có hạn mức riêng.
        let other = send("admin-b", "ops@example.com").await.unwrap();
        assert_eq!(other.status_code(), StatusCode::ACCEPTED);
    })
    .await
    .unwrap();
}

fn service() -> std::sync::Arc<crate::bounces::Bounces> {
    std::sync::Arc::new(crate::bounces::Bounces {
        hard_limit: 3,
        retention_days: 365,
        outbox: autoxide_kernel::event::Outbox::standalone(
            "mail",
            [crate::bounces::ADDRESS_SUPPRESSED, crate::bounces::SUPPRESSION_RELEASED],
        ),
        messages: None,
        directory: None,
    })
}

fn owner(tenant: &autoxide_kernel::tenancy::TenantContext) -> autoxide_kernel::access::Principal {
    autoxide_kernel::access::Principal::with_all_permissions(uuid::Uuid::from_u128(1))
        .in_tenant(tenant.id())
}

/// Khiếu nại và chặn tay cùng lúc: một dòng, một lần chặn, một event; hai lần gỡ cùng lúc: một event gỡ.
#[tokio::test]
async fn chan_va_go_cung_luc_moi_viec_mot_event() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let service = service();
        let mut tasks = Vec::new();
        for index in 0..6 {
            let (service, a) = (service.clone(), a.clone());
            tasks.push(tokio::spawn(async move {
                if index % 2 == 0 {
                    let feedback = Feedback::new("race@example.com", FeedbackKind::Complaint);
                    service.record_feedback(&a, feedback).await.map(|_| ())
                } else {
                    service.suppress(&a, &owner(&a), "race@example.com").await.map(|_| ())
                }
            }));
        }
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        assert_eq!(events(app.database()).await, ["mail.address_suppressed"]);
        let filter = crate::bounces::BounceFilter::default();
        let page = autoxide_kernel::pagination::PageRequest::default();
        let rows = service.list(&a, &owner(&a), &filter, &page).await.unwrap().data;
        assert_eq!((rows.len(), rows[0].row.complaint_count), (1, 3));
        let id = rows[0].row.id;

        let releases: Vec<_> = (0..4)
            .map(|_| {
                let (service, a) = (service.clone(), a.clone());
                tokio::spawn(async move { service.release(&a, &owner(&a), id).await })
            })
            .collect();
        for release in releases {
            assert!(release.await.unwrap().unwrap().row.suppressed_at.is_none());
        }
        assert_eq!(
            events(app.database()).await,
            ["mail.address_suppressed", "mail.suppression_released"]
        );
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ: chặn tay vừa ghi vẫn làm thư bị bỏ, gỡ chặn vẫn thấy dòng đang chặn.
#[tokio::test]
async fn chan_va_go_khong_dua_vao_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        let service = service();
        let bounce = service.suppress(&a, &owner(&a), "late@example.com").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&a, Mail::new("late@example.com", "Hi", "Hello")).await.unwrap();
        drain(&app).await;
        assert!(outbox.mails().is_empty(), "a fresh suppression is honoured");
        let released = service.release(&a, &owner(&a), bounce.row.id).await.unwrap();
        assert!(released.row.suppressed_at.is_none());
        assert_eq!(released.row.skipped_count, 1);
        assert_eq!(
            events(app.database()).await,
            ["mail.address_suppressed", "mail.suppression_released"]
        );
    })
    .await
    .unwrap();
}

/// Lời từ chối nhận thư (khiếu nại, chặn tay) không bị dọn theo hạn giữ; chặn tay làm mới mốc giữ của dòng cũ;
/// dòng chặn vì dội cứng thì dọn như thường.
#[tokio::test]
async fn tu_choi_nhan_thu_giu_toi_khi_go() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let service = service();
        let now = autoxide_kernel::time::Timestamp::now();
        let year_ago = now - autoxide_kernel::time::Duration::from_hours(24 * 360);
        // Dòng cũ (dội một lần gần một năm trước), rồi hôm nay chặn tay.
        let transaction = a.db().begin_write().await.unwrap();
        service
            .record_hard_at(&transaction, &a, "old@example.com", "550 5.1.1", year_ago)
            .await
            .unwrap();
        for hour in [0, 25, 50] {
            let at = year_ago + autoxide_kernel::time::Duration::from_hours(hour);
            service
                .record_hard_at(&transaction, &a, "gone@example.com", "550 5.1.1", at)
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();
        let manual = service.suppress(&a, &owner(&a), "old@example.com").await.unwrap();
        assert!(manual.row.last_at > year_ago, "suppressing renews the retention clock");
        service
            .record_feedback(&a, Feedback::new("spam@example.com", FeedbackKind::Complaint))
            .await
            .unwrap();
        let later = now + autoxide_kernel::time::Duration::from_hours(24 * 400);
        let deleted =
            service.cleanup(autoxide_testkit::all_tenants(a.database()), later).await.unwrap();
        assert_eq!(deleted, 1, "only the address suppressed after bounces is swept");
        assert!(!record(&app, "admin-a", "old@example.com").await.is_null());
        assert!(!record(&app, "admin-a", "spam@example.com").await.is_null());
        assert!(record(&app, "admin-a", "gone@example.com").await.is_null());
    })
    .await
    .unwrap();
}

/// Tool MCP đòi cùng permission như REST; thư thử tới địa chỉ đang chặn vẫn 202 mà bị bỏ, nguồn `mail.test`.
#[tokio::test]
async fn tool_thieu_quyen_va_thu_thu_toi_dia_chi_chan() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let reader = app.mcp("reader-a").await.unwrap();
        for (name, arguments) in [
            ("mail.suppress_mail_address", json!({"email": "x@example.com"})),
            ("mail.send_test_mail", json!({"to": "x@example.com"})),
        ] {
            // Người thiếu permission không thấy tool: gọi thì bị từ chối như tool không có.
            let denied = reader.call_tool(tool(name, arguments)).await.unwrap_err();
            assert!(format!("{denied:?}").contains("Unknown tool"), "{name}: {denied:?}");
        }
        let suppressed = app
            .post("/api/v1/mail/bounces/suppress")
            .token("admin-a")
            .json(json!({"email": "blocked@example.com"}))
            .send()
            .await
            .unwrap();
        assert_eq!(suppressed.status_code(), StatusCode::OK);
        let sent = app
            .post("/api/v1/mail/test")
            .token("admin-a")
            .json(json!({"to": "blocked@example.com"}))
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status_code(), StatusCode::ACCEPTED);
        drain(&app).await;
        assert!(outbox.mails().is_empty());
        let blocked = record(&app, "admin-a", "blocked@example.com").await;
        assert_eq!(
            (&blocked["skipped"], &blocked["last_skipped_source"]),
            (&json!(1), &json!("mail.test"))
        );
    })
    .await
    .unwrap();
}

/// Tool MCP `mail.record_mail_feedback`: cùng service, cùng permission `mail.feedback.write` với
/// `POST /api/v1/mail/feedback` — khiếu nại chặn ngay, gọi lại vô hại, thiếu quyền / địa chỉ hỏng thì lỗi.
#[tokio::test]
async fn phan_hoi_qua_mcp() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let mcp = app.mcp("admin-a").await.unwrap();
        let complaint = json!({"email": "ada@example.com", "kind": "complaint"});
        let first = mcp.call_tool(tool("mail.record_mail_feedback", complaint.clone())).await;
        let first = first.unwrap();
        assert_ne!(first.is_error, Some(true), "{first:?}");
        assert_eq!(first.structured_content.unwrap()["data"]["suppressed"], json!(true));
        let again = mcp.call_tool(tool("mail.record_mail_feedback", complaint.clone())).await;
        assert_eq!(again.unwrap().structured_content.unwrap()["data"]["suppressed"], json!(false));
        let ada = record(&app, "admin-a", "ada@example.com").await;
        assert_eq!((&ada["suppressed"], &ada["complaints"]), (&json!(true), &json!(2)), "{ada}");
        assert_eq!(record(&app, "admin-b", "ada@example.com").await, Value::Null);

        let denied = app.mcp("reader-a").await.unwrap();
        let denied = denied.call_tool(tool("mail.record_mail_feedback", complaint)).await;
        assert!(denied.is_err() || denied.is_ok_and(|result| result.is_error == Some(true)));
        let invalid = mcp
            .call_tool(tool(
                "mail.record_mail_feedback",
                json!({"email": "x", "kind": "complaint"}),
            ))
            .await;
        assert!(invalid.is_err() || invalid.is_ok_and(|result| result.is_error == Some(true)));
        let unknown = json!({"email": "x@example.com", "kind": "soft_bounce"});
        let unknown = mcp.call_tool(tool("mail.record_mail_feedback", unknown)).await;
        assert!(unknown.is_err() || unknown.is_ok_and(|result| result.is_error == Some(true)));
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc: người nhận từ chối thư thì vẫn ghi được (chặn tay, khiếu nại); gỡ chặn là việc thường nên bị từ chối.
#[tokio::test]
async fn khach_chi_doc_van_chan_dia_chi_va_ghi_khieu_nai() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let path = format!("/api/v1/kernel/tenants/{}", app.tenant("a").await.unwrap().id());
        let locked = app.patch(&path).token("platform").json(json!({"read_only": true}));
        assert_eq!(locked.send().await.unwrap().status_code(), StatusCode::OK);
        for (path, body) in [
            ("bounces/suppress", json!({"email": "ada@example.com"})),
            ("feedback", json!({"email": "bob@example.com", "kind": "complaint"})),
        ] {
            let request = app.post(&format!("/api/v1/mail/{path}")).token("admin-a").json(body);
            let answer = request.send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{path}: {}", answer.text());
        }
        let ada = record(&app, "admin-a", "ada@example.com").await;
        let path = format!("/api/v1/mail/bounces/{}", ada["id"].as_str().unwrap());
        let answer = app.request(Method::DELETE, &path).token("admin-a").send().await.unwrap();
        assert_eq!(answer.json()["code"], "tenant_read_only", "{}", answer.text());
    })
    .await
    .unwrap();
}
