//! File module tự lưu (`RecordFiles::store`) khi tách / gộp: đi cùng bản ghi như file tải lên, module gọi lại với cùng khoá
//! ở khách nào đang giữ bản ghi cũng nhận đúng file đã lưu, và hạn tự xoá đi theo từng bản.

use autoxide_files::api::NewFile;
use autoxide_kernel::time::Duration;

use super::*;

fn printed(key: &str, content: &str) -> NewFile {
    NewFile::new(key, "invoice.txt", "text/plain", content.to_owned())
}

/// Module lưu ở khách `slug`, trên bản ghi `record`.
async fn store(site: &Site, slug: &str, record: &RecordKey, file: NewFile) -> Uuid {
    let tenant = site.tenant(slug).await;
    let stored = site.blog.files().store(&tenant, Actor::system(), record, file).await.unwrap();
    settle(&site.app).await;
    stored.id
}

#[tokio::test]
async fn stored_files_follow_their_record_and_stay_one() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, staying) = (&site.going, &site.staying);
        let leaves = store(&site, "a", going, printed("pdf", "leaves")).await;
        let stays = store(&site, "a", staying, printed("pdf", "stays")).await;
        // Bài ở lại cũng dùng file của bài rời đi: tách xong mỗi bên một bản, cùng hạn tự xoá.
        let until = Timestamp::now() + Duration::from_hours(24 * 30);
        let shared = store(&site, "a", going, printed("dated", "shared").delete_after(until)).await;
        site.attach("a", shared, &[staying]).await;

        site.split().await;
        assert_eq!(site.held("a-north", going).await, contents(&["leaves", "shared"]));
        assert_eq!(site.held("a", staying).await, contents(&["stays", "shared"]));
        // Job của module chạy lại sau khi tách, ở khách đang giữ bản ghi: đúng file đã lưu.
        assert_eq!(store(&site, "a-north", going, printed("pdf", "again")).await, leaves);
        assert_eq!(store(&site, "a", staying, printed("pdf", "again")).await, stays);
        let new = store(&site, "a-north", going, printed("v2", "second")).await;

        site.merge().await;
        assert_eq!(site.held("a", going).await, contents(&["leaves", "shared", "second"]));
        for (key, id) in [("pdf", leaves), ("v2", new), ("dated", shared)] {
            assert_eq!(store(&site, "a", going, printed(key, "again")).await, id, "{key}");
        }
        assert_eq!(site.held("a", going).await, contents(&["leaves", "shared", "second"]));
    })
    .await
    .unwrap();
}

/// Tới hạn sau khi tách: mỗi khách xoá bản của mình, cả dòng lẫn nội dung.
#[tokio::test]
async fn both_copies_are_deleted_at_their_date() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let until = Timestamp::now() + Duration::from_hours(5);
        let dated = printed("dated", "dated").delete_after(until);
        let file = store(&site, "a", &site.going, dated).await;
        site.attach("a", file, &[&site.staying]).await;
        site.split().await;
        let a = site.tenant("a").await.id().as_uuid();
        for (slug, record) in [("a", &site.staying), ("a-north", &site.going)] {
            assert_eq!(site.held(slug, record).await, contents(&["dated"]), "{slug}");
        }

        test.clock().advance(Duration::from_hours(7));
        settle(&site.app).await;
        for (slug, record, id) in [("a", &site.staying, a), ("a-north", &site.going, site.north)] {
            assert!(site.held(slug, record).await.is_empty(), "{slug}");
            let left = site.stored(id).await;
            assert!(!left.iter().any(|key| key.contains(&file.to_string())), "{slug}: {left:?}");
        }
    })
    .await
    .unwrap();
}

/// Việc nền của cả máy chủ mở khách đúng lúc khách đang được tách: `store` bảo thử lại thay vì nói đã lưu rồi mất file; lượt dọn
/// file quá hạn chạy lúc đó để file lại cho lần sau. Xong lượt tách thì cả hai việc làm được ở khách mới.
#[tokio::test]
async fn nothing_is_stored_or_swept_during_a_split() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let until = Timestamp::now() + Duration::from_hours(3);
        store(&site, "a", &site.going, printed("dated", "dated").delete_after(until)).await;
        let service = site.app.api::<TenantRelocations>().unwrap();
        quiet(&site.app, &["a"]).await;
        let run = service.start(Actor::system(), &site.splitting(), None, false).await.unwrap();
        settle(&site.app).await;
        while service.step(run.id, "first").await.unwrap().state != "verified" {}
        without_job(&site.app).await;
        let a = site.tenant("a").await;
        let late = || printed("late", "late");
        let refused = site.blog.files().store(&a, Actor::system(), &site.going, late()).await;
        assert_eq!(refused.unwrap_err().code(), "tenant_maintenance");
        test.clock().advance(Duration::from_hours(5));
        settle(&site.app).await;
        let rows = one_row::values::<Uuid>(a.database(), "files_file", "id", a.id().as_uuid());
        assert_eq!(rows.await.len(), 1, "the sweep leaves a tenant being split alone");

        assert_eq!(service.run(run.id, "first").await.unwrap().state, "done");
        site.app.registry().invalidate(a.id());
        store(&site, "a-north", &site.going, late()).await;
        test.clock().advance(Duration::from_hours(2));
        settle(&site.app).await;
        assert_eq!(site.held("a-north", &site.going).await, contents(&["late"]));
    })
    .await
    .unwrap();
}

/// Với module tài khoản thật: người tải lên phải thuộc khách này. ID gõ tay, và tài khoản của khách khác không có quyền vào đây,
/// bị từ chối: lưu dưới ID đó thì file mất theo tài khoản của một người lạ.
#[tokio::test]
async fn an_uploader_has_an_account_in_the_tenant() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let lan = super::super::access::account(&site.app, "a", "lan").await;
        let a = site.tenant("a").await;
        for (user, accepted) in [(lan, true), (OWNER, false), (Uuid::now_v7(), false)] {
            let file = printed(&user.to_string(), "x").uploaded_by(user);
            let stored = site.blog.files().store(&a, Actor::system(), &site.staying, file).await;
            match stored {
                Ok(_) => assert!(accepted, "{user}"),
                Err(error) => {
                    assert_eq!((error.code(), accepted), ("files.uploader_unknown", false));
                }
            }
        }
    })
    .await
    .unwrap();
}
