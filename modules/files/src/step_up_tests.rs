//! Khách đánh dấu `files.manage` là nhạy cảm (đòi xác nhận lại phiên): mọi thứ người gọi làm được NHỜ quyền đó đều bị hỏi
//! — thùng rác của mọi người, lượt tải lên và file công khai của người khác, xoá file nhiễm. Thứ của mình thì không. Danh sách và từng file:
//! `list_tests.rs`. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::entity::{FileRow, SCAN_INFECTED};
use crate::testing::{no_limits, service, upload};
use crate::uploads::StartUpload;

fn code<T>(result: Result<T, Error>) -> String {
    result.map_or_else(|error| error.code().to_owned(), |_| "ok".to_owned())
}

/// Người có cả hai quyền: phiên cần xác nhận lại, và cùng người đó khi phiên đã đủ mới (không gắn `StepUp`).
fn manager() -> (Principal, Principal) {
    let fresh =
        Principal::new(Uuid::now_v7(), ["files.upload".to_owned(), "files.manage".to_owned()]);
    let step_up =
        StepUp::new(None, Duration::from_mins(15)).with_marked(["files.manage".to_owned()]);
    (fresh.clone().with_step_up(step_up), fresh)
}

fn start() -> StartUpload {
    StartUpload {
        name: "a.txt".to_owned(),
        content_type: "text/plain".to_owned(),
        size: 5,
        sha256: None,
    }
}

#[tokio::test]
async fn thung_rac_va_luot_tai_len_cua_nguoi_khac() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database);
        let eve = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let (stale, fresh) = manager();
        let page = PageRequest::first(10, Order::Desc);

        let theirs = upload(&files, &tenant, &eve, "e.txt", "text/plain", b"x").await;
        files.delete(&tenant, &eve, theirs.id).await.unwrap();
        assert_eq!(code(files.list_trash(&tenant, &stale, &page).await), "step_up_required");
        assert_eq!(files.list_trash(&tenant, &fresh, &page).await.unwrap().data.len(), 1);
        assert_eq!(files.list_trash(&tenant, &eve, &page).await.unwrap().data.len(), 1);

        let theirs = files.start_upload(&tenant, &eve, start()).await.unwrap().upload.id;
        let parts = PageRequest::first(10, Order::Asc);
        assert_eq!(code(files.upload_state(&tenant, &stale, theirs).await), "step_up_required");
        assert_eq!(
            code(files.part_targets(&tenant, &stale, theirs, &parts).await),
            "step_up_required"
        );
        assert_eq!(code(files.complete_upload(&tenant, &stale, theirs).await), "step_up_required");
        assert_eq!(code(files.cancel_upload(&tenant, &stale, theirs).await), "step_up_required");
        assert_eq!(code(files.upload_state(&tenant, &fresh, theirs).await), "ok");
        // Người không quản lý: như không có.
        let bob = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        assert_eq!(code(files.upload_state(&tenant, &bob, theirs).await), "files.upload_not_found");
        // Lượt của mình, từ đầu tới lúc có file: không bị hỏi.
        let mine = files.start_upload(&tenant, &stale, start()).await.unwrap().upload.id;
        crate::testing::send_parts(&files, &tenant, &stale, mine, b"hello", None).await;
        let done = files.complete_upload(&tenant, &stale, mine).await.unwrap();
        assert_eq!(done.file.unwrap().id, mine);
        assert!(files.upload_state(&tenant, &stale, mine).await.unwrap().file.is_some());
    })
    .await
    .unwrap();
}

/// Gắn file công khai của người khác vào bản ghi: phiên phải xác nhận lại thì báo, không lặng lẽ gắn thành mượn.
#[tokio::test]
async fn gan_file_cong_khai_cua_nguoi_khac() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database);
        let share = ["files.upload", "files.share", "files.share_permanent"].map(str::to_owned);
        let eve = Principal::new(Uuid::now_v7(), share);
        let (stale, fresh) = manager();
        let file = upload(&files, &tenant, &eve, "e.txt", "text/plain", b"x").await;
        files.publish(&tenant, &eve, file.id).await.unwrap();
        let record = crate::api::RecordKey::new("shop.product", "1").unwrap();
        assert_eq!(
            code(files.attach_file(&tenant, &stale, &record, file.id).await),
            "step_up_required"
        );
        assert_eq!(code(files.attach_file(&tenant, &fresh, &record, file.id).await), "ok");
        // Người không có quyền xem vẫn mượn được file công khai như trước.
        let writer = Principal::new(Uuid::now_v7(), Vec::<String>::new());
        assert_eq!(code(files.attach_file(&tenant, &writer, &record, file.id).await), "ok");
    })
    .await
    .unwrap();
}

/// File nhiễm của chính mình: xoá được là nhờ `files.manage`, nên cũng bị hỏi.
#[tokio::test]
async fn xoa_file_nhiem_cua_chinh_minh() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database);
        let (stale, fresh) = manager();
        let file = upload(&files, &tenant, &stale, "a.txt", "text/plain", b"x").await;
        let tx = tenant.db().begin_write().await.unwrap();
        tx.update::<FileRow>()
            .set(FileRow::SCAN_STATUS, SCAN_INFECTED.to_owned())
            .filter(FileRow::ID.eq(file.id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(code(files.delete(&tenant, &stale, file.id).await), "step_up_required");
        assert_eq!(code(files.delete(&tenant, &fresh, file.id).await), "ok");
        assert_eq!(code(files.purge(&tenant, &stale, file.id).await), "step_up_required");
        assert_eq!(code(files.purge(&tenant, &fresh, file.id).await), "ok");
    })
    .await
    .unwrap();
}
