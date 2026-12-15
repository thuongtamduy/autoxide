//! Chống gửi trùng khi nhiều lần gửi cùng loại, cùng khoá chạy cùng lúc (job chạy lại, client gọi lại): đúng một tin
//! mỗi kênh, đúng một mail, cùng một kết quả cho mọi lần gọi — cả `Notifier::notify` (module gọi) lẫn `POST /messages`
//! (gửi tay). Cả SQLite và Postgres (khoá unique `(tenant_id, kind, dedupe_key, recipient_key, channel)` quyết định,
//! không phải lần đọc trước khi ghi).

use super::*;

const CALLS: usize = 8;

#[tokio::test]
async fn gui_dong_thoi_cung_khoa_chi_mot_tin() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let notifies = (0..CALLS).map(|_| fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "same")));
        let body = json!({"kind": SHIPPED.key(), "recipient": {"user_id": Uuid::from_u128(2)}, "params": {"code": "DH001"}, "dedupe_key": "same"});
        let posts = (0..CALLS).map(|_| call(&fx.app, "POST", "/messages", "admin", Some(body.clone())));
        let (notified, posted) =
            tokio::join!(futures_util::future::join_all(notifies), futures_util::future::join_all(posts));
        let outcomes: Vec<Vec<Uuid>> = notified
            .into_iter()
            .map(|outcome| {
                let mut ids = outcome.unwrap().message_ids;
                ids.sort();
                ids
            })
            .collect();
        // Mọi lần gọi trả cùng các tin (email + trong ứng dụng).
        assert_eq!(outcomes[0].len(), 2, "{outcomes:?}");
        assert!(outcomes.iter().all(|ids| *ids == outcomes[0]), "{outcomes:?}");
        for (status, answer) in posted {
            assert_eq!(status, StatusCode::OK, "{answer}");
            let mut ids: Vec<Uuid> = serde_json::from_value(answer["data"]["message_ids"].clone()).unwrap();
            ids.sort();
            assert_eq!(ids, outcomes[0], "{answer}");
        }
        let rows = all_tenants(fx.app.database())
            .read_latest()
            .find::<crate::entity::Message>()
            .filter(crate::entity::Message::DEDUPE_KEY.eq("same".to_owned()))
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 1, "{:?}", fx.mails.sent());
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(inbox["data"].as_array().unwrap().len(), 1, "{inbox}");
    })
    .await
    .unwrap();
}
