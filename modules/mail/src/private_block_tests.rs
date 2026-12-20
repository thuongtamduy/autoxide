//! Test dấu chặn thư riêng tư (`crate::private::block`): đếm lần dội cùng luật với sổ dội, ghi đồng thời. Chạy trên
//! database gate đang chọn (SQLite và Postgres).

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::messages::MessageLog;
use crate::private::entity::PrivateBlock;
use crate::private_tests::{Outbox, app, blocks, kept, list, private};

/// Ba lần dội cứng về cùng địa chỉ của thư riêng tư cùng lúc: một dấu chặn, một lần tính.
#[tokio::test]
async fn dau_chan_dong_thoi() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "ada@example.com").await.unwrap();
        let at = Timestamp::now();
        let write = async || {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, &[block], at).await.unwrap();
            tx.commit().await.unwrap();
        };
        tokio::join!(write(), write(), write());
        assert_eq!(blocks(&app).await, 1);
        assert_eq!(strikes(&tenant, block).await, 1);

        // Dòng đã có, lần tính trước quá 24 giờ: ba lần dội cùng lúc chỉ cộng một lần.
        let later = at + Duration::from_hours(25);
        let write = async || {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, &[block], later).await.unwrap();
            tx.commit().await.unwrap();
        };
        tokio::join!(write(), write(), write());
        assert_eq!(strikes(&tenant, block).await, 2);
    })
    .await
    .unwrap();
}

/// Xoay khoá gốc: lần dội sau đó ghi dấu theo khoá hiện tại mang số lần của dấu theo khoá cũ (không đếm lại từ đầu);
/// dấu cũ ở lại, không đổi — gỡ khoá cũ sau đó vẫn chặn. Có cả hai dấu: số lớn hơn, lần tính mới hơn.
#[tokio::test]
async fn xoay_khoa_giu_so_lan_doi() {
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
        let (old, rotated, removed) =
            (log(1, Vec::new()), log(2, vec![vec![1; 32]]), log(2, Vec::new()));
        let start = Timestamp::now() - Duration::from_hours(100);
        let bounce = async |messages: &MessageLog, hours: i64| {
            let ids = messages.private_blocks(&tenant, "ada@example.com").await.unwrap();
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, &ids, start + Duration::from_hours(hours))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        bounce(&old, 0).await;
        bounce(&old, 25).await;
        let before = old.private_block(&tenant, "ada@example.com").await.unwrap();
        assert_eq!(strikes(&tenant, before).await, 2);

        bounce(&rotated, 50).await;
        let after = rotated.private_block(&tenant, "ada@example.com").await.unwrap();
        assert_ne!(before, after);
        assert_eq!(strikes(&tenant, after).await, 3);
        assert_eq!(blocks(&app).await, 2, "the old-key block stays until it expires");
        assert_eq!(strikes(&tenant, before).await, 2, "and is not changed");
        let ids = removed.private_blocks(&tenant, "ada@example.com").await.unwrap();
        assert!(crate::private::blocked(&tenant, ids, 3).await.unwrap());

        // Máy còn khoá cũ cộng vào dấu cũ (lên 3) trong khi dấu mới cũng 3: lần dội kế giữ 3, không cộng dư.
        bounce(&old, 60).await;
        assert_eq!(strikes(&tenant, before).await, 3);
        bounce(&rotated, 61).await;
        assert_eq!(strikes(&tenant, after).await, 3);
        // Dấu mới ít lần hơn dấu cũ nhưng có lần tính mới hơn (giờ 85): nhận số của dấu cũ, giữ mốc 85 — lần dội ở giờ 91
        // chưa đủ 24 giờ nên không tính thêm.
        let tx = tenant.db().begin_write().await.unwrap();
        tx.update::<PrivateBlock>()
            .set(PrivateBlock::STRIKES, 1)
            .set(PrivateBlock::LAST_STRIKE_AT, start + Duration::from_hours(85))
            .filter(PrivateBlock::ID.eq(after))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        bounce(&rotated, 91).await;
        assert_eq!(strikes(&tenant, after).await, 3);
    })
    .await
    .unwrap();
}

/// Hai máy cấu hình khoá ngược nhau (đang khởi động lại cuốn chiếu) cùng ghi một lần dội: không máy nào xoá dấu của máy
/// kia, không mất số lần — địa chỉ đủ ngưỡng vẫn bị chặn dù tra theo khoá nào.
#[tokio::test]
async fn hai_may_khoa_nguoc_nhau() {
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
        let (one, two) = (log(1, vec![vec![2; 32]]), log(2, vec![vec![1; 32]]));
        let start = Timestamp::now() - Duration::from_hours(100);
        let write = async |messages: &MessageLog, hours: i64| {
            let ids = messages.private_blocks(&tenant, "ada@example.com").await.unwrap();
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, &ids, start + Duration::from_hours(hours))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        write(&one, 0).await;
        write(&one, 25).await;
        tokio::join!(write(&one, 50), write(&two, 50));
        for messages in [&one, &two] {
            let ids = messages.private_blocks(&tenant, "ada@example.com").await.unwrap();
            assert!(crate::private::blocked(&tenant, ids.clone(), 3).await.unwrap());
            assert!(!crate::private::blocked(&tenant, ids, 4).await.unwrap(), "counted once");
        }
    })
    .await
    .unwrap();
}

/// `AUTOXIDE_SECRET_KEY_PREVIOUS` chứa đúng khoá hiện tại (xoay khoá hai bước): một dấu, vẫn đếm đúng.
#[tokio::test]
async fn khoa_cu_trung_khoa_hien_tai() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let same = MessageLog::new(Arc::new(
            SecretKey::new(app.database().clone(), Some(vec![1; 32]))
                .with_previous(vec![vec![1; 32]]),
        ));
        let ids = same.private_blocks(&tenant, "ada@example.com").await.unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], ids[1]);
        let start = Timestamp::now() - Duration::from_hours(100);
        for hours in [0, 25] {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, &ids, start + Duration::from_hours(hours))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        assert_eq!(blocks(&app).await, 1);
        assert_eq!(strikes(&tenant, ids[0]).await, 2);
    })
    .await
    .unwrap();
}

/// Số lần dội đã tính của dấu chặn `block`.
async fn strikes(tenant: &TenantContext, block: Uuid) -> i32 {
    let row = tenant
        .db()
        .read_latest()
        .find::<PrivateBlock>()
        .filter(PrivateBlock::ID.eq(block))
        .one()
        .await
        .unwrap()
        .expect("a block");
    row.strikes
}

/// Dấu chặn thư riêng tư đếm lần dội cùng luật với sổ dội (`AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`, mặc định 3, mỗi lần tính
/// cách nhau ít nhất 24 giờ): một lần dội không chặn im lặng thư trả lời chủ thể; đủ ngưỡng thì chặn.
#[tokio::test]
async fn dau_chan_dem_lan_doi_theo_nguong() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "ada@example.com").await.unwrap();
        let start = Timestamp::now() - Duration::from_hours(100);
        let bounce = async |hours: i64| {
            let tx = tenant.db().begin_write().await.unwrap();
            let at = start + Duration::from_hours(hours);
            crate::private::block(&tx, &tenant, &[block], at).await.unwrap();
            tx.commit().await.unwrap();
        };
        let queued = async || {
            let before = kept(&app).await;
            mailer.send(&tenant, private("ada@example.com")).await.unwrap();
            kept(&app).await > before
        };

        bounce(0).await;
        assert_eq!(strikes(&tenant, block).await, 1);
        assert!(queued().await, "one bounce does not suppress");
        // Cùng đợt (chưa đủ 24 giờ): không tính thêm.
        bounce(1).await;
        assert_eq!(strikes(&tenant, block).await, 1);
        bounce(25).await;
        assert_eq!(strikes(&tenant, block).await, 2);
        assert!(queued().await, "two bounces do not suppress");
        bounce(50).await;
        assert_eq!(strikes(&tenant, block).await, 3);
        assert!(!queued().await, "the third bounce suppresses private mail");
        // Thư thường không bị dấu chặn ảnh hưởng.
        mailer.send(&tenant, Mail::new("ada@example.com", "Hi", "Ordinary.")).await.unwrap();
        assert_eq!(list(&app, "?status=queued").await["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Xoay khoá: ba lần dội cùng lúc khi dấu theo khoá cũ đã có — dấu theo khoá hiện tại nhận số lần một lần, cộng một lần; gỡ chặn
/// chạy cùng lúc với một lần dội không hồi lại số lần của dấu vừa gỡ (không deadlock: hai đường khoá cùng thứ tự).
#[tokio::test]
async fn xoay_khoa_ghi_dong_thoi() {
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
        let (old, rotated) = (log(1, Vec::new()), log(2, vec![vec![1; 32]]));
        let start = Timestamp::now() - Duration::from_hours(100);
        let write = async |ids: &[Uuid], hours: i64| {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, ids, start + Duration::from_hours(hours))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        let before = old.private_blocks(&tenant, "ada@example.com").await.unwrap();
        write(&before, 0).await;
        write(&before, 25).await;
        let ids = rotated.private_blocks(&tenant, "ada@example.com").await.unwrap();
        tokio::join!(write(&ids, 50), write(&ids, 50), write(&ids, 50));
        assert_eq!(blocks(&app).await, 2);
        assert_eq!(strikes(&tenant, ids[0]).await, 3);

        // Dấu cũ có 3 lần; gỡ chặn và một lần dội (khoá mới) cùng lúc.
        let tx = tenant.db().begin_write().await.unwrap();
        crate::private::unblock(&tx, ids.clone()).await.unwrap();
        tx.commit().await.unwrap();
        for hours in [60, 85, 110] {
            write(&before, hours).await;
        }
        assert_eq!(strikes(&tenant, before[0]).await, 3);
        let release = async || {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::unblock(&tx, ids.clone()).await.unwrap();
            tx.commit().await.unwrap();
        };
        tokio::join!(release(), write(&ids, 120));
        // Gỡ trước: lần dội đếm lại từ đầu (1). Dội trước: gỡ xoá hết. Không bao giờ còn 3 lần của dấu đã gỡ.
        let left = tenant
            .db()
            .read_latest()
            .find::<PrivateBlock>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.strikes)
            .collect::<Vec<_>>();
        assert!(left.is_empty() || left == [1], "{left:?}");
    })
    .await
    .unwrap();
}

/// Lịch dọn chạy cùng lúc với một lần dội khi cả dấu theo khoá cũ lẫn dấu theo khoá hiện tại đã quá hạn: cả hai xong
/// không lỗi (cùng thứ tự khoá), và dấu lần dội vừa làm mới không bị xoá.
#[tokio::test]
async fn lich_don_cung_luc_voi_lan_doi() {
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
        let (old, rotated) = (log(1, Vec::new()), log(2, vec![vec![1; 32]]));
        let long_ago = Timestamp::now() - Duration::from_hours(24 * 400);
        for messages in [&old, &rotated] {
            let ids = messages.private_blocks(&tenant, "ada@example.com").await.unwrap();
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, &ids, long_ago).await.unwrap();
            tx.commit().await.unwrap();
        }
        assert_eq!(blocks(&app).await, 2);
        let ids = rotated.private_blocks(&tenant, "ada@example.com").await.unwrap();
        let bounce = async || {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, &ids, Timestamp::now()).await.unwrap();
            tx.commit().await.unwrap();
        };
        let sweep = async || {
            crate::private::sweep(
                autoxide_testkit::all_tenants(&database),
                Timestamp::now(),
                365,
                365,
            )
            .await
            .unwrap()
        };
        tokio::join!(bounce(), sweep());
        // Dấu theo khoá cũ (quá hạn) có thể đã bị xoá hay chưa tuỳ thứ tự; dấu hiện tại vừa được làm mới thì luôn còn.
        assert!(strikes(&tenant, ids[0]).await >= 1);
        sweep().await;
        assert_eq!(blocks(&app).await, 1);
    })
    .await
    .unwrap();
}
