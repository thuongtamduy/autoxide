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
