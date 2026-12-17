//! Tin của `privacy.request_outcome` (gia hạn / đóng yêu cầu của chủ thể: báo chính người đó, không lộ chữ tự do, không
//! gửi trùng, không sang khách khác, người không tài khoản thì bỏ) và `privacy.dossier_deadline` (nhắc người giữ
//! `privacy.dossiers.manage` ở gốc, rơi về quản trị viên). `privacy` giả chỉ khai event. Chạy trên SQLite và Postgres.

use super::*;

use autoxide_kernel::event::Delivered;
use autoxide_kernel::unstable::access::PermissionHolders;
use autoxide_testkit::FakeHolders;

use crate::listeners;
use crate::service::NotificationsService;

use super::listeners::{
    DOSSIERS_MANAGE, Raw, Setup, deliver, hold_at_root, inbox, mails_to, record, setup, setup_with,
    twice,
};

fn outcome(request: Uuid, user: Option<u128>, outcome: &str, guardian: Option<&str>) -> Value {
    json!({
        "request_id": request,
        "subject_id": Uuid::from_u128(user.unwrap_or(99)),
        "user_id": user.map(Uuid::from_u128),
        "kind": "erase",
        "outcome": outcome,
        "due_at": "2026-12-30T08:30:00Z",
        "closed_at": if outcome == "extended" { Value::Null } else { json!("2026-12-20T09:15:00Z") },
        "guardian_relation": guardian,
    })
}

/// Gia hạn, làm xong, từ chối: mỗi kết quả một tin tới đúng chủ thể (trong ứng dụng và email), có ID yêu cầu và mốc
/// thời gian, không có chữ tự do; người khác và khách khác không nhận; giao lại không gửi hai lần.
#[tokio::test]
async fn ket_qua_yeu_cau_bao_dung_chu_the() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let request = Uuid::now_v7();
        for name in ["extended", "completed", "rejected"] {
            record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(2), name, None)))
                .await;
        }
        deliver(&app).await;

        let rows = inbox(&app, "alice").await;
        assert_eq!(rows.len(), 3, "{rows:?}");
        let titles: Vec<&str> = rows.iter().filter_map(|row| row["title"].as_str()).collect();
        assert!(titles.contains(&"More time is needed for your data request"), "{titles:?}");
        assert!(titles.contains(&"Your data request was carried out"), "{titles:?}");
        assert!(titles.contains(&"Your data request was refused"), "{titles:?}");
        for row in &rows {
            assert_eq!(row["category"], "security", "{row}");
            assert!(row["body"].as_str().unwrap().contains(&request.to_string()), "{row}");
        }
        let extended = rows.iter().find(|row| row["title"].as_str().unwrap().contains("More time"));
        assert!(extended.unwrap()["body"].as_str().unwrap().contains("2026-12-30 08:30"));
        let done = rows.iter().find(|row| row["title"].as_str().unwrap().contains("carried out"));
        assert!(done.unwrap()["body"].as_str().unwrap().contains("2026-12-20 09:15"));
        assert_eq!(mails_to(&mails, "alice@example.com").len(), 3);
        // Quản trị viên, người khác, khách khác: không nhận.
        assert!(inbox(&app, "admin").await.is_empty());
        assert!(inbox(&app, "admin-other").await.is_empty());
        assert!(mails_to(&mails, "admin@example.com").is_empty());

        // Cùng kết quả giao lại (event mới hay cùng event): không thêm tin.
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(2), "extended", None)))
            .await;
        let event = Delivered::new(
            tenant.clone(),
            "privacy",
            "privacy.request_outcome",
            outcome(request, Some(2), "completed", Some("parent")),
        );
        deliver(&app).await;
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "alice").await.len(), 3);
        assert_eq!(mails_to(&mails, "alice@example.com").len(), 3);
    })
    .await
    .unwrap();
}

/// Chủ thể không tài khoản (`user_id` null), tài khoản đã xoá, hay `user_id` của khách khác: không có ai để gửi, listener
/// trả `Ok` (không để event thử lại mãi), không tin nào (kể cả cho quản trị viên: tin này chỉ dành cho chủ thể).
/// Kết quả lạ bị bỏ. Trường lạ trong payload (chữ tự do) không lọt vào tin.
#[tokio::test]
async fn ket_qua_yeu_cau_nguoi_khong_tai_khoan_thi_bo() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let request = Uuid::now_v7();
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, None, "rejected", None))).await;
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(2), "weird", None))).await;
        // Tài khoản không còn trong danh bạ (đã xoá).
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(77), "completed", None)))
            .await;
        // `user_id` 12 chỉ có ở khách `other`: event của khách mặc định không được báo người đó.
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(12), "completed", None)))
            .await;
        deliver(&app).await;
        for who in ["admin", "alice", "dpo", "dpo-other", "admin-other"] {
            assert!(inbox(&app, who).await.is_empty(), "{who}");
        }
        assert!(mails.sent().is_empty());

        // Gọi thẳng listener: mọi ca trên trả `Ok`.
        use autoxide_kernel::event::EventHandler;
        let handler = listeners::PrivacyOutcomeListener(app.api::<NotificationsService>().unwrap());
        for (user, name) in [(None, "rejected"), (Some(77), "completed"), (Some(12), "completed")] {
            let event = Delivered::new(
                tenant.clone(),
                "privacy",
                "privacy.request_outcome",
                outcome(request, user, name, None),
            );
            handler.handle(&event).await.unwrap();
        }

        // Chữ tự do thêm vào payload (không có trong hợp đồng) không lọt vào tin.
        let mut extra = outcome(request, Some(2), "rejected", Some("parent"));
        extra["resolution"] = json!("SECRET-GROUNDS");
        record(&tenant, "privacy", None, &Raw::<5>(extra)).await;
        deliver(&app).await;
        let rows = inbox(&app, "alice").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].to_string().contains("SECRET-GROUNDS"), "{}", rows[0]);
        assert!(!mails.sent().iter().any(|mail| mail.text.contains("SECRET-GROUNDS")));
    })
    .await
    .unwrap();
}

/// Hạn cập nhật hồ sơ: người giữ `privacy.dossiers.manage` ở gốc nhận (không phải quản trị viên); không ai giữ thì
/// quản trị viên nhận; giao lại không gửi trùng.
#[tokio::test]
async fn han_ho_so_toi_nguoi_giu_permission_hay_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let Setup { app, mails, .. } =
            setup_with(test, Some(holders.clone() as Arc<dyn PermissionHolders>), None).await;
        let tenant = app.default_tenant();
        let dossier = Uuid::now_v7();
        let payload = json!({"id": dossier, "due_at": "2026-12-25T08:30:00Z", "overdue": false});

        // Không ai giữ: quản trị viên nhận.
        record(&tenant, "privacy", None, &Raw::<4>(payload.clone())).await;
        deliver(&app).await;
        let rows = inbox(&app, "admin").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "A data protection dossier must be updated soon");
        assert!(rows[0]["body"].as_str().unwrap().contains(&dossier.to_string()));
        assert!(rows[0]["body"].as_str().unwrap().contains("2026-12-25 08:30"));
        assert!(inbox(&app, "dpo").await.is_empty());

        // Có người giữ: chỉ người đó nhận, kể cả bản quá hạn.
        hold_at_root(&holders, tenant.id(), &DOSSIERS_MANAGE, 3);
        let overdue = json!({"id": dossier, "due_at": "2026-12-25T08:30:00Z", "overdue": true});
        record(&tenant, "privacy", None, &Raw::<4>(overdue)).await;
        deliver(&app).await;
        let rows = inbox(&app, "dpo").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "A data protection dossier update is overdue");
        assert_eq!(inbox(&app, "admin").await.len(), 1, "admin gets nothing more");
        assert_eq!(mails_to(&mails, "dpo@example.com").len(), 1);
        assert!(inbox(&app, "alice").await.is_empty());
        assert!(inbox(&app, "admin-other").await.is_empty());

        let event = Delivered::new(tenant.clone(), "privacy", "privacy.dossier_deadline", payload);
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "dpo").await.len(), 2, "one new notice for the new event id");
    })
    .await
    .unwrap();
}
