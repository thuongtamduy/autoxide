//! Test của gắn file vào bản ghi (cả hai database): gắn / gỡ / liệt kê; người không xem được file không gắn được;
//! route của `files` không mở thêm quyền theo khoá bản ghi; hai khách tách biệt; xoá tài khoản giữ file gắn bản ghi
//! (bỏ dấu người tải) và xoá file cá nhân; bản ghi bị xoá thì gỡ liên kết.

use super::*;
use autoxide_kernel::database::Database;
use autoxide_kernel::pagination::Order;
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use serde_json::json;

use crate::filter::FileFilter;
use crate::testing::{no_limits, service, upload};

fn att(files: &FileService) -> &dyn crate::api::Attachments {
    files
}

fn uploader(id: Uuid) -> Principal {
    Principal::new(id, ["files.upload".to_owned()])
}

fn manager(id: Uuid) -> Principal {
    Principal::new(id, ["files.manage".to_owned()])
}

fn first_page() -> PageRequest {
    PageRequest::first(50, Order::Asc)
}

fn order(id: &str) -> RecordKey {
    RecordKey::new("shop.order", id).unwrap()
}

fn other_tenant(database: &Database) -> TenantContext {
    TenantContext::new(
        autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
        "other",
        "Other",
        autoxide_kernel::unstable::tenancy::TenantStatus::Active,
        autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
        database.clone(),
    )
}

async fn read(opened: OpenedFile) -> Vec<u8> {
    let chunks: Vec<Bytes> = opened.content.try_collect().await.unwrap();
    chunks.concat()
}

async fn ids(files: &FileService, tenant: &TenantContext, record: &RecordKey) -> Vec<Uuid> {
    let page = att(files).list(tenant, record, &first_page()).await.unwrap();
    page.data.into_iter().map(|file| file.id).collect()
}

async fn events(database: &Database) -> Vec<String> {
    let sql = "SELECT name FROM files_events ORDER BY id";
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(String,)>().await;
    rows.unwrap().into_iter().map(|(name,)| name).collect()
}

fn user_deleted(tenant: &TenantContext, user: Uuid) -> Delivered {
    Delivered::new(
        tenant.clone(),
        "auth",
        autoxide_kernel::privacy::USER_DELETED.to_owned(),
        json!({"before": {"id": user}}),
    )
}

#[test]
fn khoa_ban_ghi_hop_le() {
    let key = RecordKey::parse("shop.order:0190-ab_c.1").unwrap();
    assert_eq!((key.kind(), key.id()), ("shop.order", "0190-ab_c.1"));
    for bad in [
        "shop:1",
        "Shop.order:1",
        "shop.order:",
        "shop.order:a b",
        "shop.order:a:b",
        ".x:1",
        "a.b.c:1",
    ] {
        let error = RecordKey::parse(bad).unwrap_err();
        assert_eq!(error.fields()[0].field, "record", "{bad}");
    }
    assert!(RecordKey::new("shop.order", "x".repeat(129)).is_err());
}

#[tokio::test]
async fn gan_go_va_liet_ke_theo_ban_ghi() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        let one = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"one").await;
        let two = upload(&files, &tenant, &ada, "b.txt", "text/plain", b"two").await;
        let (first, second) = (order("1"), order("2"));

        att(&files).attach(&tenant, &ada, &first, one.id).await.unwrap();
        // Gắn lại: không lỗi, không event thứ hai.
        att(&files).attach(&tenant, &ada, &first, one.id).await.unwrap();
        att(&files).attach(&tenant, &ada, &first, two.id).await.unwrap();
        att(&files).attach(&tenant, &ada, &second, two.id).await.unwrap();
        assert_eq!(ids(&files, &tenant, &first).await, [one.id, two.id]);
        assert_eq!(ids(&files, &tenant, &second).await, [two.id]);
        // Trang keyset: một file mỗi trang.
        let page =
            att(&files).list(&tenant, &first, &PageRequest::first(1, Order::Asc)).await.unwrap();
        assert_eq!(page.data.len(), 1);
        assert!(page.pagination.next_cursor.is_some());

        assert_eq!(read(att(&files).open(&tenant, &first, one.id).await.unwrap()).await, b"one");
        // Không gắn vào bản ghi này: không mở được qua nó.
        let error = att(&files).open(&tenant, &second, one.id).await.err().unwrap();
        assert_eq!(error.code(), "files.file_not_found");

        att(&files).detach(&tenant, &ada, &first, one.id).await.unwrap();
        att(&files).detach(&tenant, &ada, &first, one.id).await.unwrap();
        assert_eq!(ids(&files, &tenant, &first).await, [two.id]);
        // File vào thùng rác: biến khỏi bản ghi, khôi phục thì hiện lại.
        files.delete(&tenant, &ada, two.id).await.unwrap();
        assert!(ids(&files, &tenant, &first).await.is_empty());
        files.restore(&tenant, &ada, two.id).await.unwrap();
        assert_eq!(ids(&files, &tenant, &second).await, [two.id]);
        // Xoá vĩnh viễn: liên kết mất theo.
        files.delete(&tenant, &ada, two.id).await.unwrap();
        files.purge(&tenant, &ada, two.id).await.unwrap();
        let count = autoxide_testkit::all_tenants(&database)
            .read()
            .sql("SELECT COUNT(*) FROM files_attachments")
            .all::<(i64,)>()
            .await
            .unwrap();
        assert_eq!(count, [(0,)]);

        let names = events(&database).await;
        assert_eq!(names.iter().filter(|name| *name == "files.file_attached").count(), 3);
        assert_eq!(names.iter().filter(|name| *name == "files.file_detached").count(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_gan_duoc_file_khong_xem_duoc_va_route_khong_mo_quyen() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, eve) = (uploader(Uuid::now_v7()), uploader(Uuid::now_v7()));
        let secret = upload(&files, &tenant, &ada, "secret.txt", "text/plain", b"s").await;
        let record = order("7");

        // Eve không xem được file của Ada: không gắn được (không để lộ file có tồn tại).
        let error = att(&files).attach(&tenant, &eve, &record, secret.id).await.unwrap_err();
        assert_eq!(error.code(), "files.file_not_found");
        assert!(ids(&files, &tenant, &record).await.is_empty());

        // Ada gắn; Eve biết khoá bản ghi nhưng danh sách của `files` (REST / MCP) chỉ có file Eve vốn xem được.
        att(&files).attach(&tenant, &ada, &record, secret.id).await.unwrap();
        let filter = FileFilter { attached_to: Some(record.to_string()), ..FileFilter::default() };
        let seen = FileService::list(&files, &tenant, &eve, &filter, &first_page()).await.unwrap();
        assert!(seen.data.is_empty());
        assert!(files.get(&tenant, &eve, secret.id).await.is_err());
        let own = FileService::list(&files, &tenant, &ada, &filter, &first_page()).await.unwrap();
        assert_eq!(own.data.iter().map(|file| file.id).collect::<Vec<_>>(), [secret.id]);
        let boss = manager(Uuid::now_v7());
        let all = FileService::list(&files, &tenant, &boss, &filter, &first_page()).await.unwrap();
        assert_eq!(all.data.len(), 1);
        // Khoá sai: 422 trên trường `attached_to`.
        let bad = FileFilter { attached_to: Some("nope".to_owned()), ..FileFilter::default() };
        let error =
            FileService::list(&files, &tenant, &ada, &bad, &first_page()).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "attached_to");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_khach_tach_biet() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let (a, b) = (TenantContext::default_on(database.clone()), other_tenant(&database));
        let ada = uploader(Uuid::now_v7());
        let boss = manager(Uuid::now_v7());
        let file = upload(&files, &a, &ada, "a.txt", "text/plain", b"a").await;
        let record = order("1");
        att(&files).attach(&a, &ada, &record, file.id).await.unwrap();

        // Cùng khoá bản ghi ở khách `b`: không thấy, không mở được, không gắn được file của `a`.
        assert!(ids(&files, &b, &record).await.is_empty());
        let error = att(&files).open(&b, &record, file.id).await.err().unwrap();
        assert_eq!(error.code(), "files.file_not_found");
        let error = att(&files).attach(&b, &boss, &record, file.id).await.unwrap_err();
        assert_eq!(error.code(), "files.file_not_found");
        // Gỡ ở khách `b` không chạm liên kết của `a`.
        assert_eq!(att(&files).detach_record(&b, &boss, &record).await.unwrap(), 0);
        assert_eq!(ids(&files, &a, &record).await, [file.id]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_tai_khoan_giu_file_gan_ban_ghi_va_bo_dau_nguoi_tai() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(
            Uuid::now_v7(),
            ["files.upload".to_owned(), "files.share".to_owned()],
        );
        let boss = manager(Uuid::now_v7());
        let personal = upload(&files, &tenant, &ada, "cv.txt", "text/plain", b"cv").await;
        let invoice = upload(&files, &tenant, &ada, "invoice.txt", "text/plain", b"inv").await;
        let trashed = upload(&files, &tenant, &ada, "contract.txt", "text/plain", b"c").await;
        let record = order("9");
        att(&files).attach(&tenant, &ada, &record, invoice.id).await.unwrap();
        att(&files).attach(&tenant, &ada, &record, trashed.id).await.unwrap();
        files.delete(&tenant, &ada, trashed.id).await.unwrap();
        let link = crate::share::NewShareLink {
            expires_at: Some(autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_hours(1)),
            permanent: false,
            max_downloads: None,
        };
        files.create_share_link(&tenant, &ada, invoice.id, link).await.unwrap();

        let deleted = user_deleted(&tenant, ada.user_id());
        files.handle(&deleted).await.unwrap();
        // Nhận lại event: không sao.
        files.handle(&deleted).await.unwrap();

        // File cá nhân: mất cả dòng lẫn nội dung.
        assert!(files.get(&tenant, &boss, personal.id).await.is_err());
        assert!(files.storage().get(&personal.storage_key()).await.unwrap().is_none());
        // File gắn bản ghi: còn, đọc được qua bản ghi, không còn trỏ tới người đã xoá.
        let kept = files.get(&tenant, &boss, invoice.id).await.unwrap();
        assert_eq!(kept.owner_id, NO_OWNER);
        assert_eq!(crate::service::owner_of(&kept), None);
        assert_eq!(read(att(&files).open(&tenant, &record, invoice.id).await.unwrap()).await, b"inv");
        // File gắn bản ghi trong thùng rác: còn, khôi phục được, cũng không còn dấu người đó (cả `deleted_by`).
        let in_trash = autoxide_testkit::all_tenants(&database)
            .read()
            .sql("SELECT owner_id, deleted_by FROM files_file WHERE id = :id")
            .bind("id", trashed.id)
            .all::<(Uuid, Option<Uuid>)>()
            .await
            .unwrap();
        assert_eq!(in_trash, [(NO_OWNER, None)]);
        // Không dòng nào của module còn ID người đã xoá (link người đó tạo đã xoá).
        let left = autoxide_testkit::all_tenants(&database)
            .read()
            .sql(
                "SELECT (SELECT COUNT(*) FROM files_file WHERE owner_id = :u OR deleted_by = :u) + \
                 (SELECT COUNT(*) FROM files_share_links WHERE created_by = :u OR revoked_by = :u) + \
                 (SELECT COUNT(*) FROM files_uploads WHERE owner_id = :u)",
            )
            .bind("u", ada.user_id())
            .all::<(i64,)>()
            .await
            .unwrap();
        assert_eq!(left, [(0,)]);
        assert_eq!(
            files.export(&tenant, ada.user_id()).await.unwrap(),
            json!({"files": [], "uploads": [], "share_links": []})
        );
        // Ai đăng nhập với ID 0 (không có thật) cũng không "là chủ" của file đã bỏ dấu.
        let nobody = uploader(NO_OWNER);
        assert!(files.get(&tenant, &nobody, invoice.id).await.is_err());
        let error =
            FileService::list(&files, &tenant, &nobody, &FileFilter::default(), &first_page())
                .await
                .unwrap_err();
        assert_eq!(error.code(), "permission_denied");

        // Bản ghi bị xoá (event vòng đời `Removed`): gỡ liên kết; file không còn chủ, không còn bản ghi nào giữ thì
        // vào thùng rác.
        let removed = RecordRemoved {
            service: files.clone(),
            events: vec![ResourceEvent::new("shop.order_deleted", "shop.order", ResourceChange::Removed)],
        };
        let event = Delivered::new(tenant.clone(), "shop", "shop.order_deleted".to_owned(), json!({}))
            .subject(Some(record.to_string()));
        removed.handle(&event).await.unwrap();
        removed.handle(&event).await.unwrap();
        assert!(ids(&files, &tenant, &record).await.is_empty());
        assert!(files.get(&tenant, &boss, invoice.id).await.is_err());
        let trash = files.list_trash(&tenant, &boss, &first_page()).await.unwrap();
        assert!(trash.data.iter().any(|file| file.id == invoice.id));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn go_ban_ghi_giu_file_cua_nguoi_tai_con_tai_khoan() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        let file = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"a").await;
        let record = order("3");
        att(&files).attach(&tenant, &ada, &record, file.id).await.unwrap();
        assert_eq!(att(&files).detach_record(&tenant, &ada, &record).await.unwrap(), 1);
        assert!(ids(&files, &tenant, &record).await.is_empty());
        // File vẫn của Ada, không vào thùng rác.
        assert_eq!(files.get(&tenant, &ada, file.id).await.unwrap().owner_id, ada.user_id());
    })
    .await
    .unwrap();
}

async fn count(database: &Database, sql: &str) -> i64 {
    let all = autoxide_testkit::all_tenants(database);
    all.read().sql(sql).all::<(i64,)>().await.unwrap()[0].0
}

/// File chỉ gắn vào bản ghi mang chính ID người dùng (`auth.user:<id>`): là dữ liệu cá nhân — xoá tài khoản thì xoá, và
/// khoá bản ghi không còn giữ ID đó.
#[tokio::test]
async fn ban_ghi_cua_chinh_nguoi_dung_khong_giu_file() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        let boss = manager(Uuid::now_v7());
        let avatar = upload(&files, &tenant, &ada, "me.txt", "text/plain", b"me").await;
        let profile = RecordKey::new("auth.user", ada.user_id()).unwrap();
        let shared = upload(&files, &tenant, &ada, "both.txt", "text/plain", b"b").await;
        att(&files).attach(&tenant, &ada, &profile, avatar.id).await.unwrap();
        att(&files).attach(&tenant, &ada, &profile, shared.id).await.unwrap();
        att(&files).attach(&tenant, &ada, &order("5"), shared.id).await.unwrap();

        files.handle(&user_deleted(&tenant, ada.user_id())).await.unwrap();
        assert!(files.get(&tenant, &boss, avatar.id).await.is_err());
        assert_eq!(files.get(&tenant, &boss, shared.id).await.unwrap().owner_id, NO_OWNER);
        let simple = ada.user_id().simple().to_string();
        let left = format!(
            "SELECT COUNT(*) FROM files_attachments WHERE record LIKE '%{}' OR record LIKE '%{simple}'",
            ada.user_id()
        );
        assert_eq!(count(&database, &left).await, 0);
        assert_eq!(ids(&files, &tenant, &order("5")).await, [shared.id]);
    })
    .await
    .unwrap();
}

/// Lọc theo bản ghi kết hợp tìm theo tên (đường chỉ mục chữ thay FROM): điều kiện bản ghi vẫn áp.
#[tokio::test]
async fn loc_theo_ban_ghi_cung_tim_ten() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        let inside = upload(&files, &tenant, &ada, "Hoá đơn 1.txt", "text/plain", b"1").await;
        upload(&files, &tenant, &ada, "Hoá đơn 2.txt", "text/plain", b"2").await;
        att(&files).attach(&tenant, &ada, &order("1"), inside.id).await.unwrap();
        let filter = FileFilter {
            attached_to: Some("shop.order:1".to_owned()),
            q: Some("hoa don".to_owned()),
            ..FileFilter::default()
        };
        let page = FileService::list(&files, &tenant, &ada, &filter, &first_page()).await.unwrap();
        assert_eq!(page.data.iter().map(|file| file.id).collect::<Vec<_>>(), [inside.id]);
    })
    .await
    .unwrap();
}

/// Ghi đồng thời: hai lệnh gỡ cùng một bản ghi chỉ ghi một event mỗi liên kết; gắn đua với xoá vĩnh viễn hay với xoá
/// tài khoản không bao giờ để lại liên kết trỏ tới file đã mất.
#[tokio::test]
async fn ghi_dong_thoi_khong_de_lai_lien_ket_treo() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let boss = manager(Uuid::now_v7());
        let dangling = "SELECT COUNT(*) FROM files_attachments a WHERE NOT EXISTS \
                        (SELECT 1 FROM files_file f WHERE f.id = a.file_id)";
        for round in 0..4 {
            let ada = uploader(Uuid::now_v7());
            let record = order(&format!("r{round}"));
            let first = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"a").await;
            let second = upload(&files, &tenant, &ada, "b.txt", "text/plain", b"b").await;
            att(&files).attach(&tenant, &ada, &record, first.id).await.unwrap();
            att(&files).attach(&tenant, &ada, &record, second.id).await.unwrap();
            let before = count(
                &database,
                "SELECT COUNT(*) FROM files_events WHERE name = 'files.file_detached'",
            )
            .await;
            let (one, two) = tokio::join!(
                att(&files).detach_record(&tenant, &boss, &record),
                att(&files).detach_record(&tenant, &boss, &record),
            );
            assert_eq!(one.unwrap() + two.unwrap(), 2);
            let after = count(
                &database,
                "SELECT COUNT(*) FROM files_events WHERE name = 'files.file_detached'",
            )
            .await;
            assert_eq!(after - before, 2);

            // Gắn đua với xoá vĩnh viễn.
            files.delete(&tenant, &ada, first.id).await.unwrap();
            files.restore(&tenant, &ada, first.id).await.unwrap();
            files.delete(&tenant, &ada, first.id).await.unwrap();
            let (_, purged) = tokio::join!(
                att(&files).attach(&tenant, &boss, &record, first.id),
                files.purge(&tenant, &boss, first.id),
            );
            purged.unwrap();
            assert_eq!(count(&database, dangling).await, 0);

            // Gắn đua với xoá tài khoản: file hoặc được giữ (gắn thắng), hoặc mất cùng mọi liên kết.
            let deleted = user_deleted(&tenant, ada.user_id());
            let (attached, erased) = tokio::join!(
                att(&files).attach(&tenant, &boss, &record, second.id),
                files.handle(&deleted),
            );
            erased.unwrap();
            assert_eq!(count(&database, dangling).await, 0);
            match files.get(&tenant, &boss, second.id).await {
                Ok(kept) => {
                    assert!(attached.is_ok());
                    assert_eq!(kept.owner_id, NO_OWNER);
                    let opened = att(&files).open(&tenant, &record, second.id).await.unwrap();
                    assert_eq!(read(opened).await, b"b");
                }
                Err(_) => {
                    // File đã mất thì lệnh gắn không được báo thành công.
                    assert!(attached.is_err());
                    assert!(ids(&files, &tenant, &record).await.is_empty());
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Gỡ một bản ghi đua với gắn lại đúng cặp (bản ghi, file) của file không còn chủ: hai bên khoá cùng thứ tự (file trước,
/// liên kết sau), nên không bên nào hỏng vì khoá chéo (Postgres báo 40P01 nếu khoá ngược thứ tự).
#[tokio::test]
async fn go_va_gan_lai_cung_cap_khong_khoa_cheo() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let boss = manager(Uuid::now_v7());
        for round in 0..4 {
            let ada = uploader(Uuid::now_v7());
            let record = order(&format!("x{round}"));
            let file = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"a").await;
            att(&files).attach(&tenant, &ada, &record, file.id).await.unwrap();
            files.handle(&user_deleted(&tenant, ada.user_id())).await.unwrap();
            let (detached, attached) = tokio::join!(
                att(&files).detach_record(&tenant, &boss, &record),
                att(&files).attach(&tenant, &boss, &record, file.id),
            );
            detached.unwrap();
            // Gỡ trước thì file không chủ vào thùng rác và lệnh gắn báo không có; gắn trước thì cả hai thành công.
            if let Err(error) = attached {
                assert_eq!(error.code(), "files.file_not_found");
            }
        }
    })
    .await
    .unwrap();
}

#[test]
fn khoa_ban_ghi_uuid_mot_dang() {
    let id = Uuid::now_v7();
    let lower = RecordKey::new("shop.order", id).unwrap();
    let upper = RecordKey::new("shop.order", id.hyphenated().to_string().to_uppercase()).unwrap();
    let simple = RecordKey::new("shop.order", id.simple()).unwrap();
    assert_eq!(lower, upper);
    assert_eq!(lower, simple);
    assert_eq!(lower.id(), id.hyphenated().to_string());
}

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

/// Khoá dài đúng 200 ký tự với UUID viết liền: sau chuẩn hoá dài hơn 200 — `RecordKey` từ chối, nên hai database cùng
/// một kết quả (Postgres không báo lỗi 500 vì cột `varchar(200)`).
#[test]
fn khoa_qua_dai_sau_chuan_hoa_bi_tu_choi() {
    let kind = format!("a.{}", "b".repeat(165));
    let raw = format!("{kind}:{}", Uuid::now_v7().simple());
    assert_eq!(raw.len(), 200);
    assert!(RecordKey::parse(&raw).is_err());
    let fits = format!("a.{}:{}", "b".repeat(161), Uuid::now_v7().simple());
    assert_eq!(RecordKey::parse(&fits).unwrap().as_str().len(), 200);
}

/// Nhiều đường khoá file + liên kết chạy cùng lúc (xoá tài khoản, gỡ ba bản ghi, gắn hai lần, job dọn thùng rác):
/// không khoá chéo, không dữ liệu mang ID người đã xoá, không file sống không chủ không bản ghi, không liên kết treo.
#[tokio::test]
async fn dua_nhieu_duong_khoa() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let boss = manager(Uuid::now_v7());
        for round in 0..30 {
            let ada = Principal::new(
                Uuid::now_v7(),
                ["files.upload".to_owned(), "files.manage".to_owned()],
            );
            let (vy, old) = (uploader(Uuid::now_v7()), uploader(Uuid::now_v7()));
            let own = RecordKey::new("auth.user", ada.user_id()).unwrap();
            let (r1, r2) = (order(&format!("r1-{round}")), order(&format!("r2-{round}")));
            let mut all_ids = Vec::new();
            let mut ada_files = Vec::new();
            for index in 0..6 {
                let name = format!("{round}a{index}");
                let file = upload(&files, &tenant, &ada, &name, "text/plain", b"a").await;
                ada_files.push(file.id);
                all_ids.push(file.id);
            }
            let v1 = upload(&files, &tenant, &vy, "v1", "text/plain", b"v").await;
            let o1 = upload(&files, &tenant, &old, "o1", "text/plain", b"o").await;
            all_ids.extend([v1.id, o1.id]);
            att(&files).attach(&tenant, &ada, &r1, ada_files[0]).await.unwrap();
            att(&files).attach(&tenant, &ada, &own, ada_files[1]).await.unwrap();
            att(&files).attach(&tenant, &ada, &r1, ada_files[2]).await.unwrap();
            att(&files).attach(&tenant, &ada, &own, ada_files[2]).await.unwrap();
            att(&files).attach(&tenant, &ada, &r2, ada_files[3]).await.unwrap();
            att(&files).attach(&tenant, &vy, &own, v1.id).await.unwrap();
            att(&files).attach(&tenant, &vy, &r1, v1.id).await.unwrap();
            att(&files).attach(&tenant, &old, &own, o1.id).await.unwrap();
            att(&files).attach(&tenant, &old, &r2, o1.id).await.unwrap();
            files.handle(&user_deleted(&tenant, old.user_id())).await.unwrap();
            files.delete(&tenant, &ada, ada_files[4]).await.unwrap();
            files.delete(&tenant, &ada, v1.id).await.unwrap();
            files.restore(&tenant, &boss, v1.id).await.unwrap();
            let deleted = user_deleted(&tenant, ada.user_id());
            let later = autoxide_kernel::time::Timestamp::now()
                + autoxide_kernel::time::Duration::from_hours(1);
            let (erased, d1, d2, downed, a1, a2, purged) = tokio::join!(
                files.handle(&deleted),
                att(&files).detach_record(&tenant, &boss, &r1),
                att(&files).detach_record(&tenant, &boss, &r2),
                att(&files).detach_record(&tenant, &boss, &own),
                att(&files).attach(&tenant, &boss, &r2, ada_files[5]),
                att(&files).attach(&tenant, &boss, &r1, o1.id),
                autoxide_kernel::db::trash::Purge::purge(&*files, &tenant, &all_ids, later),
            );
            erased.unwrap();
            d1.unwrap();
            d2.unwrap();
            downed.unwrap();
            purged.unwrap();
            for attached in [a1, a2] {
                if let Err(error) = attached {
                    assert_eq!(error.code(), "files.file_not_found", "round {round}: {error}");
                }
            }
            let checks = [
                "SELECT COUNT(*) FROM files_file WHERE owner_id = :u OR deleted_by = :u",
                "SELECT COUNT(*) FROM files_share_links WHERE created_by = :u OR revoked_by = :u",
                "SELECT COUNT(*) FROM files_file f WHERE f.deleted_at IS NULL AND f.owner_id = :nil \
                 AND NOT EXISTS (SELECT 1 FROM files_attachments a WHERE a.file_id = f.id)",
                "SELECT COUNT(*) FROM files_attachments a WHERE NOT EXISTS \
                 (SELECT 1 FROM files_file f WHERE f.id = a.file_id)",
            ];
            for sql in checks {
                let all = autoxide_testkit::all_tenants(&database);
                let read = all.read();
                let query = read.sql(sql).bind("u", ada.user_id()).bind("nil", Uuid::nil());
                assert_eq!(query.all::<(i64,)>().await.unwrap(), [(0,)], "round {round}: {sql}");
            }
            let sql = format!(
                "SELECT COUNT(*) FROM files_attachments WHERE record LIKE '%{}'",
                ada.user_id()
            );
            assert_eq!(count(&database, &sql).await, 0, "round {round}");
        }
    })
    .await
    .unwrap();
}

async fn orphans(database: &Database) -> i64 {
    count(
        database,
        &format!(
            "SELECT COUNT(*) FROM files_file f WHERE f.deleted_at IS NULL AND f.owner_id = '{}' \
             AND NOT EXISTS (SELECT 1 FROM files_attachments a WHERE a.file_id = f.id)",
            Uuid::nil()
        ),
    )
    .await
}

/// Khôi phục file (trong thùng rác, gắn bản ghi) đua với xoá tài khoản người tải và gỡ bản ghi: không file sống không
/// chủ không bản ghi, không khoá chéo.
#[tokio::test]
async fn khoi_phuc_dua_go_ban_ghi() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let boss = manager(Uuid::now_v7());
        for round in 0..30 {
            let vy = uploader(Uuid::now_v7());
            let (r1, r2) = (order(&format!("k1-{round}")), order(&format!("k2-{round}")));
            let a = upload(&files, &tenant, &vy, "a", "text/plain", b"a").await;
            let b = upload(&files, &tenant, &vy, "b", "text/plain", b"b").await;
            att(&files).attach(&tenant, &vy, &r1, a.id).await.unwrap();
            att(&files).attach(&tenant, &vy, &r1, b.id).await.unwrap();
            att(&files).attach(&tenant, &vy, &r2, b.id).await.unwrap();
            files.delete(&tenant, &vy, a.id).await.unwrap();
            files.delete(&tenant, &vy, b.id).await.unwrap();
            let gone = user_deleted(&tenant, vy.user_id());
            let (erased, ra, d1, rb, d2) = tokio::join!(
                files.handle(&gone),
                files.restore(&tenant, &boss, a.id),
                att(&files).detach_record(&tenant, &boss, &r1),
                files.restore(&tenant, &boss, b.id),
                att(&files).detach_record(&tenant, &boss, &r2),
            );
            erased.unwrap();
            d1.unwrap();
            d2.unwrap();
            for restored in [ra, rb] {
                if let Err(error) = restored {
                    assert!(
                        ["files.file_unowned", "files.file_not_found"].contains(&error.code()),
                        "round {round}: {error}"
                    );
                }
            }
            assert_eq!(orphans(&database).await, 0, "round {round}");
        }
    })
    .await
    .unwrap();
}

/// Link do U tạo, V thu hồi, trên nhiều file: xoá U, xoá V và đưa một file vào thùng rác cùng lúc — không khoá chéo,
/// không còn dấu U / V ở link.
#[tokio::test]
async fn link_chia_se_hai_nguoi_bi_xoa_cung_luc() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let owner = uploader(Uuid::now_v7());
        let later = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(48);
        for round in 0..20 {
            let perms =
                ["files.manage".to_owned(), "files.share".to_owned(), "files.upload".to_owned()];
            let u = Principal::new(Uuid::now_v7(), perms.clone());
            let v = Principal::new(Uuid::now_v7(), perms);
            let mut targets = Vec::new();
            for index in 0..4 {
                let name = format!("{round}-{index}");
                let file = upload(&files, &tenant, &owner, &name, "text/plain", b"x").await;
                targets.push(file.id);
            }
            // Tạo link theo thứ tự ngược ID file, để thứ tự vật lý khác thứ tự ID.
            for id in targets.iter().rev() {
                for _ in 0..2 {
                    let input = crate::share::NewShareLink {
                        expires_at: Some(later),
                        permanent: false,
                        max_downloads: None,
                    };
                    let created = files.create_share_link(&tenant, &u, *id, input).await.unwrap();
                    files.revoke_share_link(&tenant, &v, *id, created.link.id).await.unwrap();
                }
            }
            let (gu, gv) = (user_deleted(&tenant, u.user_id()), user_deleted(&tenant, v.user_id()));
            let (eu, ev, trashed) = tokio::join!(
                files.handle(&gu),
                files.handle(&gv),
                files.delete(&tenant, &owner, targets[1]),
            );
            eu.unwrap();
            ev.unwrap();
            trashed.unwrap();
            let all = autoxide_testkit::all_tenants(&database);
            let read = all.read();
            let left = read
                .sql(
                    "SELECT COUNT(*) FROM files_share_links \
                     WHERE created_by IN (:u, :v) OR revoked_by IN (:u, :v)",
                )
                .bind("u", u.user_id())
                .bind("v", v.user_id());
            assert_eq!(left.all::<(i64,)>().await.unwrap(), [(0,)], "round {round}");
        }
    })
    .await
    .unwrap();
}
