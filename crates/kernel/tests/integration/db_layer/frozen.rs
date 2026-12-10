//! Fixture "bản sao đọc trễ" (`TestDatabase::freeze_reads`): sau khi đóng băng, `read()` (mọi handle đọc, mọi bản
//! `clone` của `Database`) thấy dữ liệu như lúc đóng băng; ghi và `read_latest()` thấy mọi commit — cả SQLite và
//! Postgres.

use super::*;

async fn count(read: &autoxide_kernel::db::TenantRead<'_>) -> i64 {
    read.find::<Counter>().count().await.unwrap()
}

#[tokio::test]
async fn doc_dong_bang_thay_ban_cu_doc_moi_nhat_thay_ban_moi() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let key = TenantKey::new(a.id());
        let tx = a.db().begin_write().await.unwrap();
        tx.insert(Counter { id: id(1), tenant_id: key, attempts: 1 }).exec().await.unwrap();
        tx.commit().await.unwrap();
        // Bản clone có trước khi đóng băng (service của ứng dụng đã dựng) cũng theo.
        let clone = database.clone();

        test.freeze_reads(&database).await.unwrap();
        let tx = a.db().begin_write().await.unwrap();
        tx.insert(Counter { id: id(2), tenant_id: key, attempts: 2 }).exec().await.unwrap();
        tx.update::<Counter>()
            .set(Counter::ATTEMPTS, 9)
            .filter(Counter::ID.eq(id(1)))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(count(&a.db().read()).await, 1, "read() sees the frozen copy");
        assert_eq!(count(&tenant(&clone, 0xA).db().read()).await, 1, "clones follow");
        let latest = a.db().read_latest().find::<Counter>().all().await.unwrap();
        assert_eq!(latest.len(), 2, "read_latest() sees every commit");
        let old =
            a.db().read().find::<Counter>().filter(Counter::ID.eq(id(1))).one().await.unwrap();
        assert_eq!(old.map(|row| row.attempts), Some(1), "read() still has the old version");
        assert!(test.freeze_reads(&database).await.is_err(), "once per database");
    })
    .await
    .unwrap();
}
