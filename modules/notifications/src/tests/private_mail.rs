//! Tin riêng tư (`private_mail.rs`) khi hàng đợi `mail` hỏng: kết quả yêu cầu trả lỗi (event được giao lại) và lần giao
//! lại gửi đúng một thư; link yêu cầu chỉ ghi log, trả `Ok`; không để lại dấu "đã gửi" khi chưa gửi. SQLite và Postgres.

use super::*;

use crate::registry::{PRIVACY_OUTCOME_COMPLETED, PRIVACY_REQUEST_TOKEN};

const GUARDIAN: &str = "guardian@example.com";

fn outcome(key: &str) -> Notification {
    Notification::new(
        PRIVACY_OUTCOME_COMPLETED.key(),
        Recipient::Email(GUARDIAN.to_owned()),
        json!({"request": "R-1", "closed_at": "2026-12-20 09:15"}),
        key,
    )
}

#[tokio::test]
async fn ket_qua_bao_loi_khi_hang_doi_hong_roi_gui_lai_dung_mot_thu() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.flaky.fail(true);
        let failed = fx.notifier.notify(DEFAULT_TENANT, outcome("o-1")).await;
        assert!(failed.is_err(), "{failed:?}");
        assert!(fx.mails.to(GUARDIAN).is_empty());

        // Giao lại khi hàng đợi đã lành: gửi (không bị chặn bởi dấu của lần lỗi), rồi lần giao sau không gửi thêm.
        fx.flaky.fail(false);
        fx.notifier.notify(DEFAULT_TENANT, outcome("o-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, outcome("o-1")).await.unwrap();
        let mails = fx.mails.to(GUARDIAN);
        assert_eq!(mails.len(), 1);
        assert!(mails[0].text.contains("R-1"), "{}", mails[0].text);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_yeu_cau_chi_ghi_log_khi_hang_doi_hong() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let link = || {
            Notification::new(
                PRIVACY_REQUEST_TOKEN.key(),
                Recipient::Email(GUARDIAN.to_owned()),
                json!({"token": "secret-token", "expires_at": "2026-12-20 09:15"}),
                "l-1",
            )
        };
        fx.flaky.fail(true);
        fx.notifier.notify(DEFAULT_TENANT, link()).await.unwrap();
        assert!(fx.mails.to(GUARDIAN).is_empty());
        fx.flaky.fail(false);
        fx.notifier.notify(DEFAULT_TENANT, link()).await.unwrap();
        assert_eq!(fx.mails.to(GUARDIAN).len(), 1);
    })
    .await
    .unwrap();
}

/// Loại riêng tư tới số điện thoại thô: cũng đi đường riêng tư — loại chỉ có kênh email nên không gửi gì, và không để
/// lại dòng nhật ký gửi (khoá chống trùng mang ID event, khoá người nhận mang số).
#[tokio::test]
async fn loai_rieng_tu_toi_so_dien_thoai_khong_de_lai_dong() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let notification = Notification::new(
            PRIVACY_OUTCOME_COMPLETED.key(),
            Recipient::Phone("+84912345678".to_owned()),
            json!({"request": "R-2", "closed_at": "2026-12-20 09:15"}),
            "phone-1",
        );
        let outcome = fx.notifier.notify(DEFAULT_TENANT, notification).await.unwrap();
        assert!(outcome.message_ids.is_empty(), "{outcome:?}");
        let rows = all_tenants(fx.app.database())
            .read()
            .find::<crate::entity::Message>()
            .all()
            .await
            .unwrap();
        assert!(rows.iter().all(|row| row.dedupe_key != "phone-1"), "{rows:?}");
    })
    .await
    .unwrap();
}
