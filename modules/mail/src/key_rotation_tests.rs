//! Xoay khoá gốc (`AUTOXIDE_SECRET_KEY` mới, khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`): dòng nhật ký, dòng riêng tư và
//! dấu chặn ghi bằng khoá cũ vẫn tra ra (phản hồi dội, bộ lọc địa chỉ, xuất dữ liệu cá nhân dùng cùng mã băm) tới khi
//! khoá cũ bị gỡ; khoá chống trùng của job làm bằng khoá cũ vẫn chặn cùng thư gửi lại. Chạy trên database gate đang
//! chọn (SQLite và Postgres).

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

/// Khoá chống trùng của bản cc / bcc: mã địa chỉ là HMAC theo khoá của khách (khách khác ra mã khác, không phải băm
/// trần); job xếp trước khi xoay khoá gốc (mã theo khoá cũ) vẫn chặn cùng thư gửi lại sau khi xoay — cả bản bcc lẫn
/// thư riêng tư.
#[tokio::test]
async fn khoa_chong_trung_on_dinh_qua_xoay_khoa() {
    use autoxide_kernel::job::{EnqueueOptions, JobQueue};
    use autoxide_kernel::unstable::mail::{Mail, Mailer};
    const OLD: &str = "old-root-key-for-the-mail-dedupe-test-0123456789";
    const NEW: &str = "new-root-key-for-the-mail-dedupe-test-0123456789";
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let settings = [("AUTOXIDE_SECRET_KEY", NEW), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD)];
        let app = crate::private_tests::app_with(test, &outbox, &settings).await;
        let tenant = app.tenant("a").await.unwrap();
        let database = app.database().clone();
        let old = MessageLog::new(Arc::new(SecretKey::new(
            database.clone(),
            Some(OLD.as_bytes().to_vec()),
        )));
        let new = MessageLog::new(Arc::new(SecretKey::new(
            database.clone(),
            Some(NEW.as_bytes().to_vec()),
        )));
        // Khách khác (cùng khoá gốc) ra mã khác; mã không phải SHA-256 trần của địa chỉ.
        let other = autoxide_kernel::tenancy::TenantContext::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            database.clone(),
        );
        let mine = new.dedupe_recipients(&tenant, "bob@example.com").await.unwrap();
        let theirs = new.dedupe_recipients(&other, "bob@example.com").await.unwrap();
        assert_ne!(mine[0], theirs[0]);
        let plain = autoxide_kernel::secret::sha256("bob@example.com");
        assert!(!plain.starts_with(&mine[0]), "{plain} / {}", mine[0]);

        // Job xếp trước khi xoay khoá: mã theo khoá cũ.
        let bcc_old = crate::service::unique_key(
            "k1",
            Role::Bcc,
            &old.dedupe_recipients(&tenant, "bob@example.com").await.unwrap()[0],
        );
        let private_old = crate::service::unique_key(
            &old.private_dedupes(&tenant, "p1").await.unwrap()[0],
            Role::To,
            "",
        );
        let queue = JobQueue::new("mail");
        let tx = tenant.db().begin_write().await.unwrap();
        for key in [bcc_old, private_old] {
            queue
                .enqueue(
                    &tx,
                    &tenant,
                    &SendMail::placeholder(),
                    EnqueueOptions::default().unique_key(key),
                )
                .await
                .unwrap()
                .expect("queued");
        }
        tx.commit().await.unwrap();
        let jobs = async || crate::private_tests::count(&app, "mail_jobs").await;
        assert_eq!(jobs().await, 2);

        // Sau khi xoay: cùng thư gửi lại — bản `to` là job mới, bản bcc và thư riêng tư không.
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer
            .send(
                &tenant,
                Mail::new("ada@example.com", "Hi", "Hello")
                    .bcc("Bob <BOB@example.com>")
                    .dedupe_key("k1".to_owned()),
            )
            .await
            .unwrap();
        assert_eq!(jobs().await, 3, "only the `to` copy is new");
        mailer
            .send(
                &tenant,
                crate::private_tests::private("ward@example.com").dedupe_key("p1".to_owned()),
            )
            .await
            .unwrap();
        assert_eq!(jobs().await, 3, "the private mail was queued before the rotation");
        // Thư khác (khoá khác): vẫn xếp như thường, bằng khoá hiện tại.
        mailer
            .send(
                &tenant,
                Mail::new("ada@example.com", "Hi", "Hello")
                    .bcc("bob@example.com")
                    .dedupe_key("k2".to_owned()),
            )
            .await
            .unwrap();
        assert_eq!(jobs().await, 5);
    })
    .await
    .unwrap();
}
