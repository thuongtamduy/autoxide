//! Sự cố tới quản trị viên của khách: webhook endpoint bị máy tắt, file nhiễm mã độc, địa chỉ mail bị chặn. Không lộ
//! địa chỉ / tên file; event giao lại không gửi trùng; sự cố lặp trong cùng khoảng (ngày / giờ) chỉ thành một tin;
//! chặn tay không báo. Gọi thẳng listener — cả SQLite và Postgres.

use super::*;

use autoxide_kernel::event::{Delivered, EventHandler};

use crate::incidents::IncidentListener;
use crate::service::NotificationsService;

async fn handle(app: &TestApp, event: &Delivered) {
    let listener = IncidentListener(app.api::<NotificationsService>().unwrap());
    listener.handle(event).await.unwrap();
}

fn at(hour: u32, minute: u32) -> Timestamp {
    Timestamp::parse_rfc3339(&format!("2026-12-12T{hour:02}:{minute:02}:00Z")).unwrap()
}

#[tokio::test]
async fn su_co_bao_quan_tri_khong_trung_khong_lo_du_lieu() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let tenant = fx.app.default_tenant();
        let endpoint = Uuid::now_v7();
        let paused = Delivered::new(
            tenant.clone(),
            "webhooks",
            "webhooks.endpoint_paused",
            json!({"before": {"url": "https://hooks.example.com", "disabled": false},
                   "after": {"url": "https://hooks.example.com", "disabled": true, "paused_reason": "delivery_failing"}}),
        )
        .subject(Some(format!("webhooks.endpoint:{endpoint}")))
        .occurred_at(at(9, 0));
        // Giao lại cùng event: một tin.
        handle(&fx.app, &paused).await;
        handle(&fx.app, &paused).await;
        // Cùng endpoint bị tắt lại trong ngày (bật lại rồi hỏng tiếp): không thêm tin.
        let again = Delivered::new(tenant.clone(), "webhooks", "webhooks.endpoint_paused", paused.payload.clone())
            .subject(paused.subject.clone())
            .occurred_at(at(15, 0));
        handle(&fx.app, &again).await;

        let file = Uuid::now_v7();
        let infected = |minute: u32, threat: &str| {
            Delivered::new(
                tenant.clone(),
                "files",
                "files.file_infected",
                json!({"file_id": file, "file": {"name": "secret-salary.xlsx", "content_type": "x", "size": 1, "sha256": "ab", "owner_id": Uuid::nil()},
                       "threat": threat}),
            )
            .occurred_at(at(10, minute))
        };
        // Hai file nhiễm trong cùng giờ: một tin. Tên mối đe doạ có chữ lạ / link bị lọc.
        handle(&fx.app, &infected(1, "Eicar-Test-Signature <a href=x>")).await;
        handle(&fx.app, &infected(30, "Other")).await;

        let suppressed = |hour: u32, reason: &str| {
            Delivered::new(
                tenant.clone(),
                "mail",
                "mail.address_suppressed",
                json!({"bounce_id": Uuid::now_v7(), "reason": reason}),
            )
            .occurred_at(at(hour, 5))
        };
        handle(&fx.app, &suppressed(11, "complaint")).await;
        handle(&fx.app, &suppressed(11, "bounces")).await;
        // Giờ khác: tin mới. Chặn tay: không báo.
        handle(&fx.app, &suppressed(12, "bounces")).await;
        handle(&fx.app, &suppressed(13, "manual")).await;
        run_jobs(&fx.app).await;

        let mails = fx.mails.sent();
        let subjects: Vec<&str> = mails.iter().map(|mail| mail.subject.as_str()).collect();
        assert_eq!(subjects.iter().filter(|s| **s == "A webhook endpoint was turned off").count(), 1, "{subjects:?}");
        assert_eq!(subjects.iter().filter(|s| **s == "Malware found in an uploaded file").count(), 1, "{subjects:?}");
        assert_eq!(subjects.iter().filter(|s| **s == "A mail address was suppressed").count(), 2, "{subjects:?}");
        assert_eq!(mails.len(), 4, "{subjects:?}");
        // Chỉ quản trị viên nhận.
        assert!(mails.iter().all(|mail| mail.to == "admin@example.com"));
        for mail in &mails {
            assert!(!mail.text.contains("secret-salary"), "{}", mail.text);
            assert!(!mail.text.contains('<'), "{}", mail.text);
        }
        let webhook = mails.iter().find(|mail| mail.subject.contains("webhook")).unwrap();
        assert!(webhook.text.contains(&endpoint.to_string()), "{}", webhook.text);
        assert!(webhook.text.contains("delivery_failing"), "{}", webhook.text);
        let malware = mails.iter().find(|mail| mail.subject.contains("Malware")).unwrap();
        assert!(malware.text.contains("Eicar-Test-Signature"), "{}", malware.text);
        // Hộp thư của quản trị viên cũng có; người thường không.
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "admin", None).await;
        assert_eq!(inbox["data"].as_array().unwrap().len(), 4, "{inbox}");
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert!(inbox["data"].as_array().unwrap().is_empty(), "{inbox}");
        // Không gửi tay được (loại máy tự gửi).
        let manual = json!({"kind": "notifications.file_infected", "recipient": {"user_id": Uuid::from_u128(2)}, "dedupe_key": "fake"});
        let (status, _) = call(&fx.app, "POST", "/messages", "admin", Some(manual)).await;
        assert!(status.is_client_error(), "{status}");
    })
    .await
    .unwrap();
}

/// Khoá chống trùng chỉ duy nhất trong một loại: tin gửi tay loại khác mang đúng khoá của tin sự cố không chặn được
/// tin sự cố. Sự cố của khách khác chỉ tới khách đó.
#[tokio::test]
async fn khoa_chong_trung_theo_loai_va_dung_khach() {
    TestDatabase::run(async |test| {
        let fx = fixture_full(test, "20", None, true).await;
        let tenant = fx.app.default_tenant();
        let hour = at(10, 0).format("%Y-%m-%dT%H");
        let admin = Uuid::from_u128(1);
        let taken = json!({"kind": SHIPPED.key(), "recipient": {"user_id": admin},
                           "params": {"code": "X"}, "dedupe_key": format!("file_infected:{hour}:{admin}")});
        let (status, answer) = call(&fx.app, "POST", "/messages", "admin", Some(taken)).await;
        assert!(status.is_success(), "{status} {answer}");
        let infected = |tenant: &TenantContext| {
            Delivered::new(
                tenant.clone(),
                "files",
                "files.file_infected",
                json!({"file_id": Uuid::now_v7(), "threat": "Eicar-Test-Signature"}),
            )
            .occurred_at(at(10, 5))
        };
        handle(&fx.app, &infected(&tenant)).await;
        run_jobs(&fx.app).await;
        let subjects: Vec<String> = fx.mails.sent().into_iter().map(|mail| mail.subject).collect();
        assert!(subjects.contains(&"Malware found in an uploaded file".to_owned()), "{subjects:?}");

        // Khách khác: tin nằm ở khách đó, không thêm gì ở khách mặc định.
        let other = fx.app.tenant("other").await.unwrap();
        handle(&fx.app, &infected(&other)).await;
        let count = |tenant: TenantContext| async move {
            tenant
                .db()
                .read_latest()
                .find::<crate::entity::Message>()
                .filter(crate::entity::Message::KIND.eq("notifications.file_infected".to_owned()))
                .all()
                .await
                .unwrap()
                .len()
        };
        assert_eq!(count(tenant.clone()).await, 2, "in_app + email ở khách mặc định");
        assert_eq!(count(other).await, 2, "in_app + email ở khách other");
    })
    .await
    .unwrap();
}
