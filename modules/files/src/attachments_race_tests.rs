//! Test của gắn file vào bản ghi khi việc xoá chạy đua (cả hai database): xoá tài khoản, gỡ bản ghi, khôi phục và
//! gắn lại xen giữa nhau không để lại liên kết treo, khoá chéo hay file không chủ.

use super::tests::*;
use super::*;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;

use crate::testing::{no_limits, service, upload};

/// File của V chỉ gắn vào bản ghi mang ID Ada: xoá V thì giữ (không chủ); xoá Ada thì liên kết mất và file không còn
/// ai giữ — vào thùng rác, không sống mãi không chủ.
#[tokio::test]
async fn khong_con_file_mo_coi_sau_khi_go_ban_ghi_cua_nguoi_bi_xoa() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let (vy, ada) = (uploader(Uuid::now_v7()), Uuid::now_v7());
        let boss = manager(Uuid::now_v7());
        let paper = upload(&files, &tenant, &vy, "giay to.txt", "text/plain", b"p").await;
        let record = RecordKey::new("auth.user", ada).unwrap();
        att(&files).attach(&tenant, &vy, &record, paper.id).await.unwrap();
        files.handle(&user_deleted(&tenant, vy.user_id())).await.unwrap();
        assert_eq!(files.get(&tenant, &boss, paper.id).await.unwrap().owner_id, NO_OWNER);

        files.handle(&user_deleted(&tenant, ada)).await.unwrap();
        assert!(ids(&files, &tenant, &record).await.is_empty());
        assert!(
            files.get(&tenant, &boss, paper.id).await.is_err(),
            "no live file without owner or record"
        );
        let trash = files.list_trash(&tenant, &boss, &first_page()).await.unwrap();
        assert!(trash.data.iter().any(|file| file.id == paper.id));
    })
    .await
    .unwrap();
}

/// Gắn file của Ada vào bản ghi mang ID Ada đua với lượt xoá tài khoản Ada: không bao giờ giữ file cá nhân, không còn
/// liên kết mang ID Ada.
#[tokio::test]
async fn gan_vao_ban_ghi_cua_nguoi_dang_bi_xoa_khong_giu_file() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let boss = manager(Uuid::now_v7());
        for round in 0..20 {
            let ada = uploader(Uuid::now_v7());
            let file =
                upload(&files, &tenant, &ada, &format!("{round}.txt"), "text/plain", b"x").await;
            let record = RecordKey::new("hr.employee", ada.user_id()).unwrap();
            let deleted = user_deleted(&tenant, ada.user_id());
            let (_, erased) = tokio::join!(
                att(&files).attach(&tenant, &boss, &record, file.id),
                files.handle(&deleted),
            );
            erased.unwrap();
            // Nhận lại event (như kernel giao lại): vẫn sạch.
            files.handle(&deleted).await.unwrap();
            let sql = format!(
                "SELECT COUNT(*) FROM files_attachments WHERE record LIKE '%{}'",
                ada.user_id()
            );
            assert_eq!(count(&database, &sql).await, 0, "round {round}");
            assert!(files.get(&tenant, &boss, file.id).await.is_err(), "round {round}");
        }
    })
    .await
    .unwrap();
}

/// Gỡ bản ghi mang ID Ada đua với lượt xoá tài khoản Ada (file trong thùng rác do Ada xoá, còn gắn vào bản ghi đó):
/// hai bên khoá file trước liên kết, theo ID — không bên nào hỏng vì khoá chéo.
#[tokio::test]
async fn go_ban_ghi_dua_voi_xoa_tai_khoan_khong_khoa_cheo() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let vy = uploader(Uuid::now_v7());
        for round in 0..20 {
            let ada = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
            let record = RecordKey::new("auth.user", ada.user_id()).unwrap();
            let mut trashed = Vec::new();
            for index in 0..3 {
                let file = upload(
                    &files,
                    &tenant,
                    &vy,
                    &format!("{round}-{index}.txt"),
                    "text/plain",
                    b"x",
                )
                .await;
                att(&files).attach(&tenant, &vy, &record, file.id).await.unwrap();
                files.delete(&tenant, &ada, file.id).await.unwrap();
                trashed.push(file.id);
            }
            let deleted = user_deleted(&tenant, ada.user_id());
            let (detached, erased) = tokio::join!(
                att(&files).detach_record(&tenant, &vy, &record),
                files.handle(&deleted),
            );
            detached.unwrap();
            erased.unwrap();
            let all = autoxide_testkit::all_tenants(&database);
            let read = all.read();
            let marked = read
                .sql("SELECT COUNT(*) FROM files_file WHERE deleted_by = :u")
                .bind("u", ada.user_id());
            assert_eq!(marked.all::<(i64,)>().await.unwrap(), [(0,)], "round {round}");
            assert!(ids(&files, &tenant, &record).await.is_empty());
        }
    })
    .await
    .unwrap();
}

/// Kho thử: lần xoá nội dung đầu tiên của file `target` thì "người quản lý" khôi phục nó và gắn vào bản ghi (chen vào
/// đúng lúc lượt xoá tài khoản đang xoá nội dung).
struct RestoreOnDelete {
    inner: Arc<dyn autoxide_kernel::unstable::storage::Storage>,
    hook: std::sync::Mutex<Option<(Database, Uuid, Uuid)>>,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::storage::Storage for RestoreOnDelete {
    async fn put(
        &self,
        key: &str,
        content: autoxide_kernel::unstable::storage::ByteStream,
    ) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await?;
        let hook = self.hook.lock().unwrap().take();
        if let Some((database, tenant, file)) = hook {
            let all = autoxide_testkit::all_tenants(&database);
            let transaction = all.begin_write().await.unwrap();
            transaction
                .sql("UPDATE files_file SET deleted_at = NULL, deleted_by = NULL WHERE id = :id")
                .bind("id", file)
                .execute()
                .await
                .unwrap();
            transaction
                .sql(
                    "INSERT INTO files_attachments (tenant_id, record, file_id, created_at) \
                     VALUES (:t, 'shop.order:late', :id, :at)",
                )
                .bind("t", tenant)
                .bind("id", file)
                .bind("at", autoxide_kernel::time::Timestamp::now())
                .execute()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        Ok(())
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}

/// Khôi phục và gắn file đúng lúc lượt xoá tài khoản vừa xoá nội dung của nó: dòng file và liên kết vẫn bị xoá (nội
/// dung đã mất) — không để lại dòng không nội dung mang dữ liệu người đã xoá.
#[tokio::test]
async fn khoi_phuc_luc_dang_xoa_noi_dung_van_xoa_dong() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let local =
            crate::store::ObjectStorage::open(&crate::config::Backend::Local { dir }).unwrap();
        let storage =
            Arc::new(RestoreOnDelete { inner: Arc::new(local), hook: Default::default() });
        let (files, database) =
            crate::testing::service_on(test, no_limits(), storage.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        let boss = manager(Uuid::now_v7());
        let file = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"a").await;
        *storage.hook.lock().unwrap() = Some((database.clone(), tenant.id().as_uuid(), file.id));

        files.handle(&user_deleted(&tenant, ada.user_id())).await.unwrap();
        assert!(storage.hook.lock().unwrap().is_none(), "the restore ran");
        assert!(files.get(&tenant, &boss, file.id).await.is_err());
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 0);
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_attachments").await, 0);
    })
    .await
    .unwrap();
}

/// Kho thử: lần xoá nội dung đầu tiên thì chèn một liên kết (file `file` của người khác) vào bản ghi mang ID người đang
/// bị xoá — như một lệnh gắn commit giữa chừng lượt xoá tài khoản.
struct AttachOnDelete {
    inner: Arc<dyn autoxide_kernel::unstable::storage::Storage>,
    hook: std::sync::Mutex<Option<(Database, Uuid, Uuid, String)>>,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::storage::Storage for AttachOnDelete {
    async fn put(
        &self,
        key: &str,
        content: autoxide_kernel::unstable::storage::ByteStream,
    ) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await?;
        let hook = self.hook.lock().unwrap().take();
        if let Some((database, tenant, file, record)) = hook {
            let all = autoxide_testkit::all_tenants(&database);
            let transaction = all.begin_write().await.unwrap();
            transaction
                .sql(
                    "INSERT INTO files_attachments (tenant_id, record, file_id, created_at) \
                     VALUES (:t, :r, :id, :at)",
                )
                .bind("t", tenant)
                .bind("r", record)
                .bind("id", file)
                .bind("at", autoxide_kernel::time::Timestamp::now())
                .execute()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        Ok(())
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}

/// File của Vy gắn vào `hr.employee:<Ada>` giữa lúc xoá tài khoản Ada: không liên kết nào còn mang ID Ada, và file
/// không chủ không bản ghi nào giữ không còn sống.
#[tokio::test]
async fn lien_ket_ban_ghi_nguoi_bi_xoa_gan_giua_chung_khong_con_lai() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let local =
            crate::store::ObjectStorage::open(&crate::config::Backend::Local { dir }).unwrap();
        let storage = Arc::new(AttachOnDelete { inner: Arc::new(local), hook: Default::default() });
        let (files, database) =
            crate::testing::service_on(test, no_limits(), storage.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, vy) = (uploader(Uuid::now_v7()), uploader(Uuid::now_v7()));
        upload(&files, &tenant, &ada, "a.txt", "text/plain", b"a").await;
        let paper = upload(&files, &tenant, &vy, "v.txt", "text/plain", b"v").await;
        let record = RecordKey::new("hr.employee", ada.user_id()).unwrap();
        *storage.hook.lock().unwrap() =
            Some((database.clone(), tenant.id().as_uuid(), paper.id, record.as_str().to_owned()));
        files.handle(&user_deleted(&tenant, ada.user_id())).await.unwrap();
        assert!(storage.hook.lock().unwrap().is_none(), "the attach ran");
        let sql = format!(
            "SELECT COUNT(*) FROM files_attachments WHERE record LIKE '%{}'",
            ada.user_id()
        );
        assert_eq!(count(&database, &sql).await, 0, "a link still carries the deleted user's id");
        // File của Vy (còn chủ) vẫn sống.
        assert!(files.get(&tenant, &vy, paper.id).await.is_ok());
    })
    .await
    .unwrap();
}

/// File không chủ vào thùng rác vì không còn bản ghi giữ: không khôi phục được (`files.file_unowned`).
#[tokio::test]
async fn khong_khoi_phuc_file_khong_chu_khong_ban_ghi() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let vy = uploader(Uuid::now_v7());
        let boss = manager(Uuid::now_v7());
        let file = upload(&files, &tenant, &vy, "v.txt", "text/plain", b"v").await;
        let record = order("k1");
        att(&files).attach(&tenant, &vy, &record, file.id).await.unwrap();
        files.handle(&user_deleted(&tenant, vy.user_id())).await.unwrap();
        att(&files).detach_record(&tenant, &boss, &record).await.unwrap();
        assert!(files.get(&tenant, &boss, file.id).await.is_err());
        let error = files.restore(&tenant, &boss, file.id).await.unwrap_err();
        assert_eq!(error.code(), "files.file_unowned");
        let orphans = autoxide_testkit::all_tenants(&database)
            .read()
            .sql(
                "SELECT COUNT(*) FROM files_file f WHERE f.deleted_at IS NULL AND f.owner_id = :nil \
                 AND NOT EXISTS (SELECT 1 FROM files_attachments a WHERE a.file_id = f.id)",
            )
            .bind("nil", Uuid::nil())
            .all::<(i64,)>()
            .await
            .unwrap();
        assert_eq!(orphans, [(0,)]);
    })
    .await
    .unwrap();
}
