//! Email chưa xác minh, cả SQLite và Postgres: tài khoản chưa xác minh email không nhận thông báo qua email
//! (kể cả tin bảo mật) — địa chỉ có thể là của người khác do ai đó gõ nhầm hay mạo danh lúc đăng ký. Tin trong ứng
//! dụng vẫn tới. Địa chỉ thô (`Recipient::Email`, như link yêu cầu của `privacy`) không phải tài khoản nên vẫn gửi.

use super::*;

fn to_bob(kind: &NotificationKind, key: &str) -> Notification {
    Notification::new(
        kind.key(),
        Recipient::User(Uuid::from_u128(BOB)),
        json!({"code": "DH009"}),
        key,
    )
}

#[tokio::test]
async fn email_chua_xac_minh_khong_nhan_thong_bao_qua_email() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        for (kind, key) in [(&SHIPPED, "bob-order"), (&SIGN_IN, "bob-sign-in")] {
            let outcome = fx.notifier.notify(DEFAULT_TENANT, to_bob(kind, key)).await.unwrap();
            assert!(
                outcome
                    .skipped
                    .iter()
                    .any(|skip| skip.channel == Channel::Email
                        && skip.reason == SkipReason::NoAddress),
                "{key}: {outcome:?}"
            );
        }
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        for key in ["bob-order", "bob-sign-in"] {
            let sent = statuses(&fx.app, key).await;
            assert_eq!(sent["email"], ("skipped".to_owned(), "no_address".to_owned()), "{key}");
            assert_eq!(sent["in_app"].0, "sent", "{key}");
        }
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "bob", None).await;
        assert_eq!(inbox["data"].as_array().unwrap().len(), 2, "{inbox}");

        // Cùng địa chỉ nêu thẳng (không qua tài khoản): bên gửi tự chịu trách nhiệm về địa chỉ, vẫn gửi.
        let raw = Notification::new(
            SHIPPED.key(),
            Recipient::Email("bob@example.com".to_owned()),
            json!({"code": "DH010"}),
            "bob-raw",
        );
        fx.notifier.notify(DEFAULT_TENANT, raw).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to_user, None);
    })
    .await
    .unwrap();
}

/// Tin email đã xếp hàng mà lúc gửi địa chỉ không còn dùng được (tin ghi trước luật "chỉ email đã xác minh", tài khoản
/// đổi email trong lúc tin chờ): job gửi hỏi lại `auth` và bỏ với `no_address`, không gửi tới địa chỉ cũ.
#[tokio::test]
async fn luc_gui_hoi_lai_dia_chi_cua_tai_khoan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "stale-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "stale-2")).await.unwrap();
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        // Tin 1: như ghi trước luật, cho tài khoản chưa xác minh.
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::USER_ID, Some(Uuid::from_u128(BOB)))
            .set(crate::entity::Message::ADDRESS, Some("bob@example.com".to_owned()))
            .filter(crate::entity::Message::DEDUPE_KEY.eq("stale-1".to_owned()))
            .filter(crate::entity::Message::CHANNEL.eq("email".to_owned()))
            .exec()
            .await
            .unwrap();
        // Tin 2: địa chỉ cũ của alice (đã đổi email trong lúc tin chờ).
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::ADDRESS, Some("old-alice@example.com".to_owned()))
            .filter(crate::entity::Message::DEDUPE_KEY.eq("stale-2".to_owned()))
            .filter(crate::entity::Message::CHANNEL.eq("email".to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        for key in ["stale-1", "stale-2"] {
            let sent = statuses(&fx.app, key).await;
            assert_eq!(sent["email"], ("skipped".to_owned(), "no_address".to_owned()), "{key}");
        }
        // Tin bình thường vẫn tới.
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "fresh")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 1);
    })
    .await
    .unwrap();
}
