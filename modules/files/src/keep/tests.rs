//! Test của file phải giữ (cả hai database): không đường nào xoá được file, bỏ dấu thì xoá được; file mượn, file trong thùng
//! rác không đánh dấu được; đánh dấu đua với xoá.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use crate::api::{Attachments as _, Kept, RecordKey, Which};
use crate::entity::FileRow;
use crate::takedown::tests::{Fixture, article, owned_by, uploader};

fn manager() -> Principal {
    Principal::with_all_permissions(Uuid::now_v7())
}

async fn keep(fx: &Fixture, record: &RecordKey, which: Which<'_>) -> Kept {
    fx.blog.keep(&fx.tenant, Actor::system(), record, which).await.unwrap()
}

async fn unkeep(fx: &Fixture, record: &RecordKey) {
    fx.blog.unkeep(&fx.tenant, Actor::system(), record, Which::All).await.unwrap();
}

fn user_deleted(fx: &Fixture, user: Uuid) -> Delivered {
    let name = autoxide_kernel::privacy::USER_DELETED.to_owned();
    Delivered::new(fx.tenant.clone(), "auth", name, json!({"before": {"id": user}}))
}

#[tokio::test]
async fn khong_ai_xoa_duoc_file_phai_giu() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let shops = owned_by(&fx.files, "shop");
        let (item, bill) = (article("1"), RecordKey::new("shop.bill", "7").unwrap());
        let file = fx.public("sold", &[&item, &bill]).await;
        assert_eq!(keep(&fx, &item, Which::All).await.kept, [file]);
        assert_eq!(keep(&fx, &item, Which::All).await.kept, [file]);
        shops.keep(&fx.tenant, Actor::system(), &bill, Which::All).await.unwrap();
        // Đánh dấu lại không ghi event thứ hai.
        assert_eq!(fx.events(&["files.file_kept"]).await.len(), 2);

        // Người tải lên, người quản lý, và tool MCP: như nhau.
        for who in [fx.ada.clone(), manager()] {
            let error = fx.files.delete(&fx.tenant, &who, file).await.unwrap_err();
            assert_eq!(error.code(), "files.file_kept");
            // Không nói bản ghi nào, kể cả loại: người tải lên có thể không được biết.
            let said = error.to_string();
            assert!(said.contains("a record needs it"), "{said}");
            assert!(!said.contains("blog") && !said.contains("shop"), "{said}");
        }
        let tools = crate::tools::all(&fx.files);
        let delete = tools.iter().find(|tool| tool.name() == "delete_file").unwrap();
        let input = json!({"id": file});
        let error = delete.call(fx.tenant.clone(), fx.ada.clone(), input).await.unwrap_err();
        assert_eq!(error.code(), "files.file_kept");
        // Người không xem được file không biết nó có tồn tại.
        let error = fx.files.delete(&fx.tenant, &uploader(), file).await.unwrap_err();
        assert_eq!(error.code(), "files.file_not_found");
        assert!(fx.open(file).await);

        // Còn một bản ghi giữ thì vẫn không xoá được; gỡ liên kết là thôi giữ.
        unkeep(&fx, &item).await;
        unkeep(&fx, &item).await;
        assert_eq!(fx.events(&["files.file_unkept"]).await.len(), 1);
        let error = fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap_err();
        assert_eq!(error.code(), "files.file_kept");
        fx.files.detach(&fx.tenant, &fx.ada, &bill, file).await.unwrap();
        fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap();
        fx.files.purge(&fx.tenant, &fx.ada, file).await.unwrap();
    })
    .await
    .unwrap();
}

/// File mang dấu mà nằm trong thùng rác (không đường nào của module tạo ra được): xoá hẳn và job dọn vẫn chừa.
#[tokio::test]
async fn xoa_han_va_job_don_chua_file_phai_giu() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let kept = fx.upload("kept", &[&article("1")]).await;
        let gone = fx.upload("gone", &[]).await;
        keep(&fx, &article("1"), Which::All).await;
        let all = autoxide_testkit::all_tenants(&fx.database);
        let write = all.begin_write().await.unwrap();
        let old = Timestamp::now() - Duration::from_days(90);
        let trash = write.sql("UPDATE files_file SET deleted_at = :at").bind("at", old);
        trash.execute().await.unwrap();
        write.commit().await.unwrap();

        let error = fx.files.purge(&fx.tenant, &fx.ada, kept).await.unwrap_err();
        assert_eq!(error.code(), "files.file_kept");
        let purge: &dyn autoxide_kernel::db::trash::Purge = &*fx.files;
        purge.purge(&fx.tenant, &[kept, gone], Timestamp::now()).await.unwrap();
        let read = fx.tenant.db().read_latest();
        let left = read.find::<FileRow>().with_deleted().all().await.unwrap();
        assert_eq!(left.iter().map(|file| file.id).collect::<Vec<_>>(), [kept]);
        assert!(fx.files.storage().get(&left[0].storage_key()).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn noi_ro_file_khong_giu_duoc() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let record = article("1");
        let own = fx.upload("own", &[&record]).await;
        let binned = fx.upload("binned", &[&record]).await;
        fx.files.delete(&fx.tenant, &fx.ada, binned).await.unwrap();
        // Người viết không có quyền gì ở `files` mượn ảnh công khai của Ada: không giữ mãi ảnh đó được.
        let lent = fx.public("lent", &[]).await;
        let writer = Principal::new(Uuid::now_v7(), []);
        fx.files.attach(&fx.tenant, &writer, &record, lent).await.unwrap();
        let stranger = fx.upload("stranger", &[&article("2")]).await;

        let only = [own, binned, lent, stranger];
        let result = keep(&fx, &record, Which::Only(&only)).await;
        let expected = Kept {
            kept: vec![own],
            borrowed: vec![lent],
            in_trash: vec![binned],
            not_attached: vec![stranger],
        };
        assert_eq!(result, expected);
        for file in [lent, stranger] {
            fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap();
        }
        // Bản ghi của module khác: lỗi lập trình, không đổi gì.
        let foreign = RecordKey::new("shop.bill", "7").unwrap();
        assert!(fx.blog.keep(&fx.tenant, Actor::system(), &foreign, Which::All).await.is_err());
        // Khách khác cùng khoá bản ghi: không thấy file nào.
        let other = crate::testing::other_tenant(&fx.database);
        let there = fx.blog.keep(&other, Actor::system(), &record, Which::Only(&[own])).await;
        assert_eq!(there.unwrap(), Kept { not_attached: vec![own], ..Kept::default() });
    })
    .await
    .unwrap();
}

/// Xoá tài khoản người tải lên: file phải giữ còn nguyên, còn dấu. Bản ghi mang chính ID người đó thì không giữ được.
#[tokio::test]
async fn xoa_tai_khoan_giu_file_tru_ban_ghi_ve_nguoi_do() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let about = RecordKey::new("blog.author", fx.ada.user_id()).unwrap();
        let bill = fx.upload("bill", &[&article("1")]).await;
        let portrait = fx.upload("portrait", &[&about]).await;
        assert_eq!(keep(&fx, &article("1"), Which::All).await.kept, [bill]);
        assert_eq!(keep(&fx, &about, Which::All).await.kept, [portrait]);
        fx.files.handle(&user_deleted(&fx, fx.ada.user_id())).await.unwrap();
        let boss = manager();
        assert!(fx.files.get(&fx.tenant, &boss, portrait).await.is_err());
        let error = fx.files.delete(&fx.tenant, &boss, bill).await.unwrap_err();
        assert_eq!(error.code(), "files.file_kept");
        // Module bỏ hẳn bản ghi: dấu đi cùng liên kết, file không chủ vào thùng rác như thường.
        fx.withdraw(&article("1"), Which::All).await;
        assert!(fx.row(bill).await.deleted_at.is_some());
        fx.files.purge(&fx.tenant, &boss, bill).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đánh dấu đua với xoá: module được báo "đã giữ" thì file còn sống; không thì file đã vào thùng rác và module biết.
#[tokio::test]
async fn danh_dau_dua_voi_xoa() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        for round in 0..20 {
            let record = article(&round.to_string());
            let file = fx.upload("raced", &[&record]).await;
            let (kept, deleted) = tokio::join!(
                fx.blog.keep(&fx.tenant, Actor::system(), &record, Which::All),
                fx.files.delete(&fx.tenant, &fx.ada, file),
            );
            let kept = kept.unwrap();
            let binned = fx.row(file).await.deleted_at.is_some();
            match deleted {
                Ok(()) => assert_eq!((kept.in_trash, binned), (vec![file], true), "round {round}"),
                Err(error) => {
                    assert_eq!(error.code(), "files.file_kept", "round {round}");
                    assert_eq!((kept.kept, binned), (vec![file], false), "round {round}");
                }
            }
        }
    })
    .await
    .unwrap();
}
