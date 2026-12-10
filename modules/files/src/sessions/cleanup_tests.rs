//! Test của phần kết thúc và dọn upload session (`cleanup.rs`), trên cả hai database: hạn, trần sống, job dọn,
//! hạn mức, xoá tài khoản, nội dung mồ côi. Đồ dùng chung ở `sessions/tests.rs`.

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::storage::Storage as _;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::super::LIFETIME_FACTOR;
use super::super::tests::*;
use crate::entity::SessionRow;

/// Phiên quá hạn: không nhận phần, không hoàn tất; job dọn xoá phiên, đẩy job xoá nội dung, chạy lại không sao;
/// phiên đã xong giữ file, dòng của nó bị xoá sau một tuần. Mỗi phần gia hạn phiên, nhưng không quá
/// `LIFETIME_FACTOR` lần hạn kể từ lúc tạo.
#[tokio::test]
async fn phien_het_han_duoc_don() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = DatabaseRegistry::single(database.clone());
        let ada = uploader();
        let abandoned = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, abandoned, 1).await.unwrap();
        let done = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, done).await;
        let file = complete(&files, &tenant, &ada, done).await;
        let purge = async |at: Timestamp| {
            files
                .purge_sessions(&registry, autoxide_testkit::all_tenants(&database), at)
                .await
                .unwrap()
        };
        assert_eq!(purge(Timestamp::now()).await, 0);

        set_expiry(&tenant, abandoned, Timestamp::now() - Duration::from_hours(1)).await;
        let late = put(&files, &tenant, &ada, abandoned, 2).await.unwrap_err();
        assert_eq!(late.code(), "files.upload_session_expired");
        let late = files.request_completion(&tenant, &ada, abandoned).await.unwrap_err();
        assert_eq!(late.code(), "files.upload_session_expired");

        assert_eq!(purge(Timestamp::now()).await, 1);
        assert_eq!(purge(Timestamp::now()).await, 0);
        let gone = files.session(&tenant, &ada, abandoned).await.unwrap_err();
        assert_eq!(gone.code(), "files.upload_session_not_found");
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_parts").await, 0);
        run_remove_parts(&files, &tenant, abandoned).await;
        assert!(
            storage
                .keys_with_prefix(&format!("files-parts/{abandoned}/"))
                .await
                .unwrap()
                .is_empty()
        );

        let week = Timestamp::now() + Duration::from_hours(24 * 9);
        purge(week).await;
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_sessions").await, 0);
        assert!(files.get(&tenant, &ada, file.id).await.is_ok());

        // Trần sống: phiên tạo từ 6,5 lần hạn trước chỉ được gia hạn tới 7 lần hạn kể từ lúc tạo.
        let ttl = files.sessions.ttl;
        let old = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        let created_at = Timestamp::now() - Duration::from_micros(ttl.as_micros() * 13 / 2);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<SessionRow>()
            .set(SessionRow::CREATED_AT, created_at)
            .filter(SessionRow::ID.eq(old))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        put(&files, &tenant, &ada, old, 1).await.unwrap();
        let state = files.session(&tenant, &ada, old).await.unwrap();
        assert_eq!(
            state.session.expires_at,
            created_at + ttl.checked_mul(LIFETIME_FACTOR).unwrap()
        );
        assert!(state.session.expires_at < Timestamp::now() + ttl);
    })
    .await
    .unwrap();
}

/// Job dọn không kẹt: hơn một lô phiên quá hạn của một khách không mở được đứng đầu hàng vẫn để job đi tới phiên
/// của khách khác phía sau.
#[tokio::test]
async fn don_khong_ket_sau_khach_loi() {
    TestDatabase::run(async |test| {
        let (files, _storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        // Sổ chỉ biết khách mặc định: khách `other` không mở được.
        let registry = DatabaseRegistry::single(database.clone());
        let other = other_tenant(&database);
        let ada = uploader();
        let early = Timestamp::now() - Duration::from_hours(2);
        for _ in 0..101 {
            let id = files.start_session(&other, &ada, request(None)).await.unwrap().session.id;
            set_expiry(&other, id, early).await;
        }
        let ours = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        set_expiry(&tenant, ours, Timestamp::now() - Duration::from_hours(1)).await;
        let removed = files
            .purge_sessions(&registry, autoxide_testkit::all_tenants(&database), Timestamp::now())
            .await
            .unwrap();
        assert_eq!(removed, 1);
        assert!(files.session(&tenant, &ada, ours).await.is_err());
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_sessions").await, 101);
    })
    .await
    .unwrap();
}

/// Dữ liệu cá nhân: bản xuất có phiên tải lên; tài khoản bị xoá thì phiên (đang chờ, đang nối) của người đó bị xoá
/// cùng nội dung phần; job hoàn tất chạy sau đó không tạo file nào.
#[tokio::test]
async fn xoa_tai_khoan_xoa_phien() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, bob) = (uploader(), uploader());
        let waiting = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, waiting, 1).await.unwrap();
        let joining = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, joining).await;
        files.request_completion(&tenant, &ada, joining).await.unwrap();
        let kept = files.start_session(&tenant, &bob, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &bob, kept, 1).await.unwrap();

        let exported = files.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported["upload_sessions"].as_array().unwrap().len(), 2);
        assert_eq!(exported["upload_sessions"][0]["name"], "hello.txt");

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        files.handle(&deleted).await.unwrap();
        files.handle(&deleted).await.unwrap();
        run_completion(&files, &tenant, joining).await.unwrap();
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 0);
        assert!(storage.keys_with_prefix("files/").await.unwrap().is_empty());
        assert_eq!(storage.keys_with_prefix("files-parts/").await.unwrap().len(), 1);
        let exported = files.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported, json!({"files": [], "upload_sessions": []}));
        assert_eq!(files.session(&tenant, &bob, kept).await.unwrap().received_parts, 1);
    })
    .await
    .unwrap();
}

/// Job dọn mồ côi hằng ngày: nội dung phần không còn phiên sống bị xoá (sau 24 giờ); phần của phiên đang chờ và
/// file đang nối của phiên `completing` (chưa có dòng file) thì giữ.
#[tokio::test]
async fn don_noi_dung_phan_mo_coi() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = DatabaseRegistry::single(database.clone());
        let ada = uploader();
        let waiting = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, waiting, 1).await.unwrap();
        let joining = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, joining).await;
        files.request_completion(&tenant, &ada, joining).await.unwrap();
        storage.put(&format!("files/{joining}"), body(b"half")).await.unwrap();
        let dead = Uuid::now_v7();
        let orphan = crate::entity::part_key(dead, Uuid::now_v7());
        storage.put(&orphan, body(b"left over")).await.unwrap();

        let later = Timestamp::now() + Duration::from_hours(25);
        files.clean_orphans(&registry, later).await.unwrap();
        assert!(storage.get(&orphan).await.unwrap().is_none());
        assert_eq!(
            storage.keys_with_prefix(&format!("files-parts/{waiting}/")).await.unwrap().len(),
            1
        );
        assert_eq!(
            storage.keys_with_prefix(&format!("files-parts/{joining}/")).await.unwrap().len(),
            3
        );
        assert!(storage.get(&format!("files/{joining}")).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

/// Bộ đếm đối soát hạn mức (`StorageCounter`) cộng cỡ của phiên chưa xong với file đã có: chỗ giữ sót được sửa lại
/// đúng; phiên đã xong chỉ còn tính qua file của nó, phiên huỷ không tính.
#[tokio::test]
async fn bo_dem_han_muc_cong_phien_chua_xong() {
    use autoxide_kernel::unstable::entitlement::UsageCounter as _;
    TestDatabase::run(async |test| {
        let (files, _storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let counter = crate::service::StorageCounter;
        let waiting = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        let done = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        let dropped = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        assert_eq!(counter.count(&tenant).await.unwrap(), 33);
        put_all(&files, &tenant, &ada, done).await;
        complete(&files, &tenant, &ada, done).await;
        files.cancel_session(&tenant, &ada, dropped).await.unwrap();
        assert_eq!(counter.count(&tenant).await.unwrap(), 22);
        files.cancel_session(&tenant, &ada, waiting).await.unwrap();
        assert_eq!(counter.count(&tenant).await.unwrap(), 11);
    })
    .await
    .unwrap();
}

/// Job dọn mồ côi không xoá nội dung của file đang ở thùng rác (khôi phục được); xoá vĩnh viễn rồi thì nội dung mất.
#[tokio::test]
async fn don_mo_coi_giu_noi_dung_file_trong_thung_rac() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = DatabaseRegistry::single(database.clone());
        let ada = uploader();
        let file = files.upload(&tenant, &ada, "keep.txt", None, body(b"keep")).await.unwrap();
        files.delete(&tenant, &ada, file.id).await.unwrap();

        let later = Timestamp::now() + Duration::from_hours(25);
        files.clean_orphans(&registry, later).await.unwrap();
        assert!(storage.get(&file.storage_key()).await.unwrap().is_some(), "trashed content kept");
        files.restore(&tenant, &ada, file.id).await.unwrap();
        assert!(files.download(&tenant, &ada, file.id, |_| false).await.unwrap().is_some());
    })
    .await
    .unwrap();
}
