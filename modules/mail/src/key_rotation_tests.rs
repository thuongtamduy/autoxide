//! Xoay khoá gốc (`AUTOXIDE_SECRET_KEY` mới, khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`): dòng nhật ký, dòng riêng tư và
//! dấu chặn ghi bằng khoá cũ vẫn tra ra (phản hồi dội, bộ lọc địa chỉ, xuất dữ liệu cá nhân dùng cùng mã băm) tới khi
//! khoá cũ bị gỡ. Chạy trên database gate đang chọn (SQLite và Postgres).

use std::sync::Arc;

use autoxide_kernel::secret::SecretKey;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::messages::{MessageLog, Status};
use crate::private_tests::{Outbox, app};
use crate::service::{Role, SendMail};

#[tokio::test]
async fn tra_duoc_dong_ghi_bang_khoa_goc_cu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let database = app.database().clone();
        let log = |current: u8, previous: Vec<Vec<u8>>| {
            MessageLog::new(Arc::new(
                SecretKey::new(database.clone(), Some(vec![current; 32])).with_previous(previous),
            ))
        };
        let old = log(1, Vec::new());
        let rotated = log(2, vec![vec![1; 32]]);
        let removed = log(2, Vec::new());

        // Ghi bằng khoá cũ: một thư thường, một thư riêng tư, một dấu chặn (một lần dội; tra với ngưỡng 1).
        let (user, sent, private) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let entry = old
            .entry(&tenant, "Ada@Example.com", None, Status::Sent, Role::To, Some(user), sent)
            .await
            .unwrap();
        let kept = crate::private::Kept {
            user_id: None,
            message_id: private,
            recipient_hash: old.private_hash(&tenant, private, "bob@example.com").await.unwrap(),
        };
        let block = old.private_block(&tenant, "bob@example.com").await.unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        old.record(&tx, &tenant, Uuid::now_v7(), entry).await.unwrap();
        crate::private::keep(&tx, &tenant, Uuid::now_v7(), kept, &SendMail::placeholder())
            .await
            .unwrap();
        crate::private::block(&tx, &tenant, &[block], autoxide_kernel::time::Timestamp::now())
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // Khoá cũ đã gỡ: không tra ra gì.
        assert_eq!(removed.find_copy(&tenant, sent, "ada@example.com").await.unwrap(), None);
        assert_eq!(removed.find_copy(&tenant, private, "bob@example.com").await.unwrap(), None);
        let blocks = removed.private_blocks(&tenant, "bob@example.com").await.unwrap();
        assert!(!crate::private::blocked(&tenant, blocks, 1).await.unwrap());

        // Khoá cũ còn trong `AUTOXIDE_SECRET_KEY_PREVIOUS`: tra ra cả ba.
        let copy = rotated.find_copy(&tenant, sent, "ada@example.com").await.unwrap();
        assert!(matches!(copy, Some((_, false))), "{copy:?}");
        let copy = rotated.find_copy(&tenant, private, "bob@example.com").await.unwrap();
        assert!(matches!(copy, Some((_, true))), "{copy:?}");
        let blocks = rotated.private_blocks(&tenant, "bob@example.com").await.unwrap();
        assert_eq!(blocks.len(), 2);
        assert!(crate::private::blocked(&tenant, blocks.clone(), 1).await.unwrap());
        // Phản hồi theo địa chỉ (không nêu thư) trúng thư ghi bằng khoá cũ, trả tài khoản nhận của nó.
        let hashes = rotated.recipient_hashes(&tenant, "ada@example.com").await.unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        let found = rotated.reported(&tx, hashes, Status::Bounced, None).await.unwrap();
        // Gỡ chặn gỡ dấu chặn ghi bằng mọi khoá.
        crate::private::unblock(&tx, blocks.clone()).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(found, Some(user));
        assert!(!crate::private::blocked(&tenant, blocks, 1).await.unwrap());
    })
    .await
    .unwrap();
}
