//! Xoá dấu của người đã xoá tài khoản theo từng lô file (cả hai database): người từng dọn thùng rác hay thu hồi link cho cả
//! khách để dấu trên nhiều file hơn một lô, và một file có thể mang nhiều link hơn một lô.

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::{PeoplePage, PersonalData as _, USER_DELETED};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::ERASE_BATCH;
use crate::entity::{AttachmentRow, FileRow, ShareLinkRow};
use crate::takedown::tests::{Fixture, article};

#[tokio::test]
async fn xoa_dau_tren_nhieu_file_hon_mot_lo() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::db::Queries as _;
        let fx = Fixture::new(test).await;
        let (gone, stays) = (Uuid::now_v7(), Uuid::now_v7());
        let now = Timestamp::now();
        let sample = fx.row(fx.upload("sample", &[&article("1")]).await).await;
        // File thứ n: ba file một dấu "đưa vào thùng rác", link đã thu hồi, bản ghi mang ID người đó; xen kẽ, và của người khác.
        let count = 2 * ERASE_BATCH + 30;
        let (mut files, mut links, mut held) = (Vec::new(), Vec::new(), Vec::new());
        let about = crate::api::RecordKey::new("blog.author", gone).unwrap();
        let link = |file: Uuid, by: Uuid| {
            let id = Uuid::now_v7();
            ShareLinkRow {
                tenant_id: sample.tenant_id,
                id,
                file_id: file,
                token_hash: id.simple().to_string(),
                created_by: stays,
                created_at: now,
                expires_at: now,
                max_downloads: None,
                downloads: 0,
                last_download_at: None,
                revoked_at: Some(now),
                revoked_by: Some(by),
            }
        };
        for index in 0..count {
            let id = Uuid::now_v7();
            let by = if index % 7 == 0 { stays } else { gone };
            let binned = index % 3 == 0;
            files.push(FileRow {
                id,
                deleted_at: binned.then_some(now),
                deleted_by: binned.then_some(by),
                ..sample.clone()
            });
            if index % 3 == 1 {
                links.push(link(id, by));
            }
            if index % 3 == 2 {
                held.push(AttachmentRow {
                    tenant_id: sample.tenant_id,
                    record: about.as_str().to_owned(),
                    file_id: id,
                    created_at: now,
                    hidden: None,
                    kept: None,
                    borrowed: None,
                    lent_elsewhere: None,
                    stored_key: None,
                });
            }
        }
        links.extend((0..ERASE_BATCH + 20).map(|_| link(files[1].id, gone)));
        let write = fx.tenant.db().begin_write().await.unwrap();
        write.insert_many(files).exec().await.unwrap();
        write.insert_many(links).exec().await.unwrap();
        write.insert_many(held).exec().await.unwrap();
        write.commit().await.unwrap();

        let body = json!({"before": {"id": gone}});
        let event = Delivered::new(fx.tenant.clone(), "auth", USER_DELETED.to_owned(), body);
        fx.files.handle(&event).await.unwrap();

        let read = fx.tenant.db().read_latest();
        let files = read.find::<FileRow>().with_deleted().all().await.unwrap();
        assert_eq!(files.len() as u64, count + 1, "file của người khác không bị xoá");
        assert!(files.iter().all(|file| file.deleted_by != Some(gone)));
        // Dấu của người khác còn nguyên.
        assert!(files.iter().any(|file| file.deleted_by == Some(stays)));
        let links = read.find::<ShareLinkRow>().all().await.unwrap();
        assert!(links.iter().all(|link| link.revoked_at.is_some()));
        assert!(links.iter().all(|link| link.revoked_by != Some(gone)));
        assert!(links.iter().any(|link| link.revoked_by == Some(stays)));
        let page = autoxide_kernel::pagination::PageRequest::first(
            10,
            autoxide_kernel::pagination::Order::Asc,
        );
        let left = fx.attachments().list(&fx.tenant, &about, &page).await.unwrap();
        assert!(left.data.is_empty());
        let people =
            fx.files.people(&fx.tenant, &PeoplePage::new(Uuid::nil(), 1000)).await.unwrap();
        assert!(!people.contains(&gone), "{people:?}");
    })
    .await
    .unwrap();
}
