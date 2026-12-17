//! Test sổ thư bị dội trên database gate đang chọn: dội cứng lúc gửi được ghi và chặn,
//! thư tới địa chỉ đang chặn không xếp hàng mà để dấu vết, chặn theo từng khách, gỡ chặn và xoá qua REST.

use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

use crate::bounces::{Bounces, address_of};
use crate::tests::{fake_smtp_answering, setup_with_database};

fn bounces(limit: u32) -> Bounces {
    Bounces {
        hard_limit: limit,
        retention_days: 365,
        outbox: Outbox::standalone(
            "mail",
            [crate::bounces::ADDRESS_SUPPRESSED, crate::bounces::SUPPRESSION_RELEASED],
        ),
        messages: None,
        directory: None,
        entitlements: None,
    }
}

/// Ghi một lần dội cứng của `address` cho `tenant`, như job gửi làm.
async fn bounce(service: &Bounces, tenant: &TenantContext, address: &str) -> bool {
    bounce_at(service, tenant, address, 0).await
}

/// Như [`bounce`], vào giờ thứ `hour` kể từ một mốc cố định.
async fn bounce_at(service: &Bounces, tenant: &TenantContext, address: &str, hour: i64) -> bool {
    let at =
        autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_hours(hour);
    let transaction = tenant.db().begin_write().await.unwrap();
    let suppressed =
        service.record_hard_at(&transaction, tenant, address, "550 5.1.1", at).await.unwrap();
    transaction.commit().await.unwrap();
    suppressed
}

#[tokio::test]
async fn doi_cung_luc_gui_duoc_ghi_va_chan_thu_sau() {
    TestDatabase::run(async |test| {
        let (port, _) = fake_smtp_answering(b"550 5.1.1 no such user\r\n").await;
        let url = format!("smtp://127.0.0.1:{port}");
        let (mailer, worker, database) = setup_with_database(
            test,
            &[("AUTOXIDE_MAIL_SMTP_URL", url.as_str()), ("AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT", "1")],
        )
        .await;
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        mailer.send(&tenant, Mail::new("Ghost <Ghost@Example.com>", "Hi", "Hello")).await.unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        let service = bounces(1);
        // Đã chặn sau một lần (ngưỡng 1): thư sau không xếp hàng, để dấu vết với nguồn của thư.
        let mut reset = Mail::new("ghost@example.com", "Reset", "Your code");
        reset.dedupe_key = Some("auth.password_reset:42".to_owned());
        mailer.send(&tenant, reset).await.unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 0, "nothing queued for a suppressed address");
        let filter = crate::bounces::BounceFilter {
            email: Some("GHOST@example.com".to_owned()),
            suppressed: Some(true),
        };
        let owner =
            autoxide_kernel::access::Principal::with_all_permissions(uuid::Uuid::from_u128(1))
                .in_tenant(tenant.id());
        let page = autoxide_kernel::pagination::PageRequest::default();
        let rows = service.list(&tenant, &owner, &filter, &page).await.unwrap().data;
        assert_eq!(rows.len(), 1);
        let row = &rows[0].row;
        assert_eq!(
            (row.address.as_str(), row.hard_count, row.last_code.as_str(), row.skipped_count),
            ("ghost@example.com", 1, "550 5.1.1", 1)
        );
        assert!(row.suppressed_at.is_some());
        assert_eq!(row.last_skipped_source.as_deref(), Some("auth.password_reset"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chan_theo_tung_khach_go_chan_va_xoa() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "owner-a", 1, &["mail.bounces.read", "mail.bounces.manage"])
            .user_in("b", "owner-b", 2, &["mail.bounces.read", "mail.bounces.manage"])
            .user_in("a", "reader-a", 3, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let service = bounces(2);
        let address = address_of("ada@example.com").unwrap();
        assert!(!bounce_at(&service, &a, &address, 0).await, "one bounce: not yet");
        assert!(!bounce_at(&service, &a, &address, 1).await, "an hour later: not counted again");
        assert!(bounce_at(&service, &a, &address, 25).await, "next day: suppressed");
        assert!(
            !bounce_at(&service, &a, &address, 50).await,
            "already suppressed: no second event"
        );

        // Chặn chỉ ở khách A: thư của khách B tới cùng địa chỉ vẫn đi.
        assert!(service.skip_if_suppressed(&a, &address, None, false).await.unwrap());
        assert!(!service.skip_if_suppressed(&b, &address, None, false).await.unwrap());
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&b, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();

        let list = |token: &'static str, query: &'static str| {
            app.get(&format!("/api/v1/mail/bounces{query}")).token(token).send()
        };
        let listed = list("owner-a", "?email=Ada@Example.com").await.unwrap();
        assert_eq!(listed.status_code(), StatusCode::OK, "{}", listed.text());
        let listed = listed.json();
        let rows = listed["data"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{listed}");
        assert_eq!(
            (&rows[0]["hard_bounces"], &rows[0]["suppressed"]),
            (&Value::from(4), &Value::Bool(true))
        );
        let id = rows[0]["id"].as_str().unwrap().to_owned();
        // Khách B không thấy, không gỡ được bản ghi của A.
        assert_eq!(list("owner-b", "").await.unwrap().json()["data"], serde_json::json!([]));
        let foreign = app.get(&format!("/api/v1/mail/bounces/{id}")).token("owner-b").send();
        assert_eq!(foreign.await.unwrap().status_code(), StatusCode::NOT_FOUND);
        let released = app.post(&format!("/api/v1/mail/bounces/{id}/release")).token("owner-b");
        assert_eq!(released.send().await.unwrap().status_code(), StatusCode::NOT_FOUND);
        // Chủ bản ghi đọc được một bản ghi theo ID.
        let own = app.get(&format!("/api/v1/mail/bounces/{id}")).token("owner-a").send();
        let own = own.await.unwrap();
        assert_eq!(own.status_code(), StatusCode::OK, "{}", own.text());
        assert_eq!(own.json()["data"]["id"], Value::from(id.as_str()));
        // Thiếu permission.
        assert_eq!(list("reader-a", "").await.unwrap().status_code(), StatusCode::FORBIDDEN);
        let bad = list("owner-a", "?email=not-an-address").await.unwrap();
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        let stats = app.get("/api/v1/mail/bounces/stats").token("owner-a").send().await.unwrap();
        let stats = stats.json();
        assert_eq!(
            (&stats["data"]["addresses"], &stats["data"]["suppressed"]),
            (&Value::from(1), &Value::from(1))
        );

        // Gỡ chặn: thư đi lại; số lần tính chặn về 0, tổng giữ nguyên.
        let released = app.post(&format!("/api/v1/mail/bounces/{id}/release")).token("owner-a");
        let released = released.send().await.unwrap();
        assert_eq!(released.status_code(), StatusCode::OK, "{}", released.text());
        let released = released.json();
        assert_eq!(
            (
                &released["data"]["suppressed"],
                &released["data"]["strikes"],
                &released["data"]["hard_bounces"]
            ),
            (&Value::Bool(false), &Value::from(0), &Value::from(4))
        );
        assert!(!service.skip_if_suppressed(&a, &address, None, false).await.unwrap());
        // Xoá dấu vết (yêu cầu của chủ dữ liệu).
        let deleted = app.delete(&format!("/api/v1/mail/bounces/{id}")).token("owner-a");
        assert_eq!(deleted.send().await.unwrap().status_code(), StatusCode::NO_CONTENT);
        assert_eq!(list("owner-a", "").await.unwrap().json()["data"], serde_json::json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_lan_doi_cung_luc_khong_tao_hai_dong() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).tenant("a").module(crate::module()).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        // Ngưỡng 2: bốn lần dội cùng lúc chỉ được tính MỘT lần (cách nhau chưa đủ 24 giờ), nên chưa chặn.
        let service = std::sync::Arc::new(bounces(2));
        let address = "race@example.com";
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let (service, a) = (service.clone(), a.clone());
                tokio::spawn(async move { bounce(&service, &a, address).await })
            })
            .collect();
        let mut suppressed = 0;
        for task in tasks {
            if task.await.unwrap() {
                suppressed += 1;
            }
        }
        assert_eq!(suppressed, 0, "four bounces at once count as one strike");
        let owner =
            autoxide_kernel::access::Principal::with_all_permissions(uuid::Uuid::from_u128(1))
                .in_tenant(a.id());
        let page = autoxide_kernel::pagination::PageRequest::default();
        let rows = service
            .list(&a, &owner, &crate::bounces::BounceFilter::default(), &page)
            .await
            .unwrap()
            .data;
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].row.hard_count, rows[0].row.strikes), (4, 1));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_theo_thoi_han_giu() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).tenant("a").module(crate::module()).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        let service = bounces(3);
        bounce(&service, &a, "old@example.com").await;
        let soon = autoxide_kernel::time::Timestamp::now();
        assert_eq!(
            service.cleanup(autoxide_testkit::all_tenants(a.database()), soon).await.unwrap(),
            0
        );
        let later = soon + autoxide_kernel::time::Duration::from_hours(24 * 366);
        assert_eq!(
            service.cleanup(autoxide_testkit::all_tenants(a.database()), later).await.unwrap(),
            1
        );
    })
    .await
    .unwrap();
}

/// Chỉ mã chắc chắn về người nhận mới vào sổ dội; lỗi của bên gửi, hộp thư đầy, thư quá cỡ không làm chặn oan.
#[test]
fn chi_ma_cua_nguoi_nhan_moi_tinh() {
    for code in ["5.1.1", "5.1.2", "5.1.3", "5.1.6", "5.1.10"] {
        assert!(crate::bounces::counts_as_hard(Some(code)), "{code}");
    }
    for code in [
        Some("5.1.0"),
        Some("5.1.7"),
        Some("5.1.8"),
        Some("5.2.1"),
        Some("5.2.2"),
        Some("5.2.3"),
        None,
    ] {
        assert!(!crate::bounces::counts_as_hard(code), "{code:?}");
    }
}

/// Qua đường gửi thật: máy chủ trả `5.1.8` (địa chỉ của BÊN GỬI bị từ chối) — event vẫn phát như cũ nhưng sổ dội
/// không ghi gì; `5.2.2` (hộp thư đầy) cũng vậy.
#[tokio::test]
async fn loi_ben_gui_khong_vao_so_doi() {
    for reply in [&b"550 5.1.8 sender address rejected\r\n"[..], &b"552 5.2.2 mailbox full\r\n"[..]]
    {
        TestDatabase::run(async |test| {
            let (port, _) = fake_smtp_answering(reply).await;
            let url = format!("smtp://127.0.0.1:{port}");
            let (mailer, worker, database) = setup_with_database(
                test,
                &[
                    ("AUTOXIDE_MAIL_SMTP_URL", url.as_str()),
                    ("AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT", "1"),
                ],
            )
            .await;
            let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
            mailer.send(&tenant, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();
            assert_eq!(worker.run_once().await.unwrap(), 1);
            let owner =
                autoxide_kernel::access::Principal::with_all_permissions(uuid::Uuid::from_u128(1))
                    .in_tenant(tenant.id());
            let page = autoxide_kernel::pagination::PageRequest::default();
            let rows = bounces(1)
                .list(&tenant, &owner, &crate::bounces::BounceFilter::default(), &page)
                .await
                .unwrap()
                .data;
            assert!(rows.is_empty(), "{:?}", String::from_utf8_lossy(reply));
            // Event vẫn phát (hợp đồng cũ), kèm `hard: false` để bên nghe không chặn người nhận.
            let events = crate::tests::failures(&database).await;
            let payload: serde_json::Value = serde_json::from_str(&events[0]).unwrap();
            assert_eq!(payload["hard"], false, "{payload}");
        })
        .await
        .unwrap();
    }
}

/// Module tắt vẫn dọn sổ thư bị dội theo hạn (`DormantContext::retention_job`): worker chạy `mail.bounces_cleanup` theo
/// lịch của nó ở database có bảng của `mail` — dòng quá `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` bị xoá (địa chỉ email
/// không được giữ chỉ vì module tắt), dòng mới giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_so_doi_theo_han() {
    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::time::{Duration, Timestamp};
    use autoxide_kernel::unstable::module::Modules;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `mail`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let service = bounces(5);
        for (address, days) in [("old@example.com", 1000), ("new@example.com", 0)] {
            let at = Timestamp::now() - Duration::from_hours(24 * days);
            let transaction = tenant.db().begin_write().await.unwrap();
            service.record_hard_at(&transaction, &tenant, address, "550 5.1.1", at).await.unwrap();
            transaction.commit().await.unwrap();
        }

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("mail", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "mail.bounces_cleanup"), "{done:?}");
        assert!(worker.list("mail", JobStatus::Failed, 10).await.unwrap().is_empty());

        use autoxide_kernel::db::Queries as _;
        let left: Vec<String> = tenant
            .db()
            .read()
            .find::<crate::bounces::entity::MailBounce>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.address)
            .collect();
        assert_eq!(left, vec!["new@example.com".to_owned()]);
    })
    .await
    .unwrap();
}

/// `mail.delivery_failed` mang địa chỉ email của người nhận: ai muốn nhận nó ra ngoài (webhook, quy tắc tự động)
/// phải tự đọc được sổ dội (`mail.bounces.read`), như `auth.user_created` đòi quyền đọc dữ liệu cá nhân. Không khai
/// thì người chỉ có `webhooks.manage` tạo được endpoint nhận email của mọi thư bị từ chối.
#[test]
fn event_thu_bi_tu_choi_chi_toi_nguoi_doc_duoc_email() {
    use autoxide_kernel::event::EventScope;
    use autoxide_kernel::module::Module as _;
    let manifest = crate::module().manifest();
    let info = manifest
        .declared_events()
        .iter()
        .find(|info| info.name() == "mail.delivery_failed")
        .unwrap();
    let readers: Vec<&str> =
        info.reader_permissions().map(|permission| permission.name()).collect();
    assert!(readers.contains(&"mail.bounces.read"), "{readers:?}");
    assert_eq!(info.scope(), Some(EventScope::Tenant));
}

/// Người gửi riêng của khách phải là một hộp thư: giá trị khác bị từ chối lúc lưu (422 nêu trường), không lưu
/// được rồi làm mọi thư của khách lỗi lúc gửi.
#[tokio::test]
async fn nguoi_gui_rieng_phai_la_hop_thu() {
    use autoxide_testkit::http::StatusCode;
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["kernel.settings.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let put = |value: &str| {
            app.put("/api/v1/kernel/settings/mail.connection.smtp.from")
                .token("admin")
                .json(serde_json::json!({"value": value}))
                .unchecked()
                .send()
        };
        let refused = put("not a mailbox").await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.json());
        let saved = put("Shop <no-reply@shop.example>").await.unwrap();
        assert_eq!(saved.status_code(), StatusCode::OK, "{}", saved.json());
    })
    .await
    .unwrap();
}

/// Thư đã xếp hàng TRƯỚC khi địa chỉ bị chặn (vd một đợt gửi hàng loạt, trong lúc đó các thư đầu dội cứng) không
/// được gửi nữa: job kiểm lại lúc gửi.
#[tokio::test]
async fn thu_da_xep_hang_khong_gui_toi_dia_chi_vua_bi_chan() {
    TestDatabase::run(async |test| {
        let (port, received) = fake_smtp_answering(b"250 ok\r\n").await;
        let url = format!("smtp://127.0.0.1:{port}");
        let (mailer, worker, database) =
            setup_with_database(test, &[("AUTOXIDE_MAIL_SMTP_URL", url.as_str())]).await;
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        mailer.send(&tenant, Mail::new("ghost@example.com", "News", "Hello")).await.unwrap();
        // Bị chặn sau khi thư đã vào hàng đợi.
        assert!(bounce(&bounces(1), &tenant, "ghost@example.com").await);
        assert_eq!(worker.run_once().await.unwrap(), 1);
        let lines = received.lock().unwrap().clone();
        assert!(!lines.iter().any(|line| line.starts_with("RCPT TO")), "{lines:?}");
    })
    .await
    .unwrap();
}
