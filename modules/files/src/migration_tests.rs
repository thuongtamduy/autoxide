//! Migration `m0003`: file có sẵn (kể cả trong thùng rác) được điền `updated_at` và `search_text`, tìm theo tên được
//! ngay sau khi nâng cấp; `down` rồi `up` lại chạy được (cả hai database).

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

async fn connect(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    Database::connect(&config.database).await.unwrap()
}

fn migrator(count: usize) -> Migrator {
    let migrations = crate::migration::all().into_iter().take(count).collect();
    Migrator::new(vec![ModuleMigrations::new("files", migrations)]).unwrap()
}

async fn insert(database: &Database, name: &str, trashed: bool) -> Uuid {
    insert_for(database, Uuid::now_v7(), name, trashed).await
}

async fn insert_for(database: &Database, tenant: Uuid, name: &str, trashed: bool) -> Uuid {
    let id = Uuid::now_v7();
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    let deleted_at = trashed.then(Timestamp::now);
    transaction
        .sql(
            "INSERT INTO files_file (tenant_id, id, owner_id, name, content_type, size, sha256, created_at, \
             scan_status, deleted_at) VALUES (:tid, :id, :owner, :name, 'text/plain', 1, 'ab', :created, \
             'unscanned', :deleted)",
        )
        .bind("tid", tenant)
        .bind("id", id)
        .bind("owner", Uuid::now_v7())
        .bind("name", name.to_owned())
        .bind("created", Timestamp::now())
        .bind("deleted", deleted_at)
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    id
}

#[tokio::test]
async fn nang_cap_dien_ten_tim_kiem_va_phien_ban_cho_file_co_san() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(2).up(&database).await.unwrap();
        let live = insert(&database, "Báo cáo 2026.pdf", false).await;
        let trashed = insert(&database, "Đã xoá.txt", true).await;
        let punctuation = insert(&database, "...", false).await;

        migrator(3).up(&database).await.unwrap();
        let sql = "SELECT id, search_text, created_at, updated_at FROM files_file";
        let rows = autoxide_testkit::all_tenants(&database)
            .read()
            .sql(sql)
            .all::<(Uuid, String, Timestamp, Timestamp)>()
            .await
            .unwrap();
        let row = |id: Uuid| rows.iter().find(|row| row.0 == id).unwrap();
        assert_eq!(row(live).1, " bao cao 2026 pdf ");
        assert_eq!(row(trashed).1, " da xoa txt ");
        assert_eq!(row(punctuation).1, "");
        for (_, _, created, updated) in &rows {
            assert_eq!(created, updated, "updated_at starts as created_at");
        }

        // Quay lại rồi lên lại: không mất, không lỗi.
        migrator(3).down(&database, "files", 1).await.unwrap();
        migrator(3).up(&database).await.unwrap();
        let count = autoxide_testkit::all_tenants(&database)
            .read()
            .sql("SELECT id FROM files_file WHERE search_text <> ''")
            .all::<(Uuid,)>()
            .await
            .unwrap()
            .len();
        assert_eq!(count, 2);
    })
    .await
    .unwrap();
}

/// Hơn một lô (500 dòng): lần chuyển lô không bỏ sót dòng nào, và `q` tìm được ngay sau khi nâng cấp.
#[tokio::test]
async fn nang_cap_qua_nhieu_lo_va_tim_theo_ten_ngay() {
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::search::word_key;

    use crate::entity::FileRow;
    use crate::filter::NAME_SEARCH;

    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        migrator(2).up(&database).await.unwrap();
        for n in 0..1100 {
            let name =
                if n % 100 == 7 { format!("Báo cáo {n}.pdf") } else { format!("tep {n}.txt") };
            insert_for(&database, tenant.id().as_uuid(), &name, n % 250 == 0).await;
        }
        migrator(3).up(&database).await.unwrap();
        // Lên hết các migration sau để đọc được bằng `FileRow` (đủ cột hiện tại).
        migrator(usize::MAX).up(&database).await.unwrap();

        let rows = autoxide_testkit::all_tenants(&database)
            .read()
            .sql("SELECT name, search_text, created_at, updated_at FROM files_file")
            .all::<(String, String, Timestamp, Timestamp)>()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1100);
        for (name, text, created, updated) in &rows {
            assert_eq!(text, &word_key(name), "{name}");
            assert_eq!(created, updated, "{name}");
        }
        let read = tenant.db().read();
        let request = autoxide_kernel::pagination::PageRequest::first(200, Default::default());
        let found =
            NAME_SEARCH.page(read.find::<FileRow>(), Some("bao cao"), &request).await.unwrap();
        // 11 tên khớp (n = 7, 107, … 1007); không có dòng nào của thùng rác (n chia hết 250 không rơi vào 7 mod 100).
        assert_eq!(found.data.len(), 11);
    })
    .await
    .unwrap();
}

/// Migration `m0005`: bảng liên kết tạo trên dữ liệu có sẵn, `down` gỡ hẳn, `up` lại chạy được (cả hai database).
#[tokio::test]
async fn bang_lien_ket_len_xuong_duoc() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(4).up(&database).await.unwrap();
        let file = insert(&database, "hoá đơn.pdf", false).await;
        migrator(5).up(&database).await.unwrap();
        let count = "SELECT COUNT(*) FROM files_attachments";
        let all = autoxide_testkit::all_tenants(&database);
        assert_eq!(all.read().sql(count).all::<(i64,)>().await.unwrap(), [(0,)]);
        migrator(5).down(&database, "files", 1).await.unwrap();
        assert!(all.read().sql(count).all::<(i64,)>().await.is_err());
        migrator(5).up(&database).await.unwrap();
        assert_eq!(all.read().sql(count).all::<(i64,)>().await.unwrap(), [(0,)]);
        let read = all.read();
        let kept = read.sql("SELECT COUNT(*) FROM files_file WHERE id = :id").bind("id", file);
        assert_eq!(kept.all::<(i64,)>().await.unwrap(), [(1,)]);
    })
    .await
    .unwrap();
}

/// Migration `m0006`: cột `published_at` thêm vào bảng có dữ liệu, file có sẵn không công khai; `down` gỡ cột, `up` lại
/// chạy được (cả hai database).
#[tokio::test]
async fn cot_cong_khai_len_xuong_duoc() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(5).up(&database).await.unwrap();
        let file = insert(&database, "logo.png", false).await;
        migrator(6).up(&database).await.unwrap();
        let all = autoxide_testkit::all_tenants(&database);
        let public = "SELECT COUNT(*) FROM files_file WHERE published_at IS NOT NULL";
        assert_eq!(all.read().sql(public).all::<(i64,)>().await.unwrap(), [(0,)]);
        migrator(6).down(&database, "files", 1).await.unwrap();
        assert!(all.read().sql(public).all::<(i64,)>().await.is_err());
        migrator(6).up(&database).await.unwrap();
        assert_eq!(all.read().sql(public).all::<(i64,)>().await.unwrap(), [(0,)]);
        let read = all.read();
        let kept = read.sql("SELECT COUNT(*) FROM files_file WHERE id = :id").bind("id", file);
        assert_eq!(kept.all::<(i64,)>().await.unwrap(), [(1,)]);
    })
    .await
    .unwrap();
}

/// Migration `m0007`: file công khai và liên kết có sẵn không bị giữ lại; `down` gỡ cột, `up` lại chạy được (cả hai
/// database).
#[tokio::test]
async fn cot_an_file_len_xuong_duoc() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(6).up(&database).await.unwrap();
        let file = insert(&database, "logo.png", false).await;
        let all = autoxide_testkit::all_tenants(&database);
        let transaction = all.begin_write().await.unwrap();
        transaction
            .sql(
                "INSERT INTO files_attachments (tenant_id, record, file_id, created_at) \
                 VALUES (:t, 'shop.order:1', :id, :at)",
            )
            .bind("t", Uuid::now_v7())
            .bind("id", file)
            .bind("at", Timestamp::now())
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let open = [
            "SELECT COUNT(*) FROM files_file WHERE withheld_at IS NULL",
            "SELECT COUNT(*) FROM files_attachments WHERE hidden IS NULL",
        ];
        migrator(7).up(&database).await.unwrap();
        for sql in open {
            assert_eq!(all.read().sql(sql).all::<(i64,)>().await.unwrap(), [(1,)], "{sql}");
        }
        migrator(7).down(&database, "files", 1).await.unwrap();
        for sql in open {
            assert!(all.read().sql(sql).all::<(i64,)>().await.is_err(), "{sql}");
        }
        migrator(7).up(&database).await.unwrap();
        for sql in open {
            assert_eq!(all.read().sql(sql).all::<(i64,)>().await.unwrap(), [(1,)], "{sql}");
        }
    })
    .await
    .unwrap();
}

/// Migration `m0008`: file có sẵn không là bản chép của ai; `down` gỡ cột, `up` lại chạy được (cả hai database).
#[tokio::test]
async fn file_co_san_khong_la_ban_chep() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(7).up(&database).await.unwrap();
        let file = insert(&database, "a.txt", false).await;
        let copied = async || {
            let read = autoxide_testkit::all_tenants(&database);
            let rows: Vec<(Uuid, Option<String>)> = read
                .read_latest()
                .sql("SELECT id, copied_from FROM files_file")
                .all()
                .await
                .unwrap();
            rows
        };
        migrator(8).up(&database).await.unwrap();
        assert_eq!(copied().await, [(file, None)]);
        migrator(8).down(&database, "files", 1).await.unwrap();
        migrator(8).up(&database).await.unwrap();
        assert_eq!(copied().await, [(file, None)]);
    })
    .await
    .unwrap();
}

/// Migration `m0014`: hai cột dấu của lượt tách biến mất, dòng có sẵn còn nguyên; `down` đưa cột về (rỗng), `up` lại chạy được (cả hai database).
#[tokio::test]
async fn bo_dau_cua_luot_tach() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let names = crate::migration::all();
        let before = names.iter().position(|one| one.name() == "m0014_drop_split_marks").unwrap();
        migrator(before).up(&database).await.unwrap();
        insert(&database, "a.txt", false).await;
        let all = autoxide_testkit::all_tenants(&database);
        let copied = "SELECT COUNT(*) FROM files_file WHERE copied_from IS NULL";
        let lent = "SELECT COUNT(*) FROM files_attachments WHERE lent_elsewhere IS NULL";
        for _ in 0..2 {
            assert_eq!(all.read().sql(copied).all::<(i64,)>().await.unwrap(), [(1,)]);
            assert_eq!(all.read().sql(lent).all::<(i64,)>().await.unwrap(), [(0,)]);
            migrator(before + 1).up(&database).await.unwrap();
            assert!(all.read().sql(copied).all::<(i64,)>().await.is_err());
            assert!(all.read().sql(lent).all::<(i64,)>().await.is_err());
            let kept = "SELECT COUNT(*) FROM files_file";
            assert_eq!(all.read().sql(kept).all::<(i64,)>().await.unwrap(), [(1,)]);
            migrator(before + 1).down(&database, "files", 1).await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Migration `m0009`: ảnh có sẵn chưa biết kích thước; `down` gỡ hai cột, `up` lại chạy được (cả hai database). Vị trí
/// tính theo tên: số thứ tự có thể bỏ trống.
#[tokio::test]
async fn cot_kich_thuoc_anh_len_xuong_duoc() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        let names = crate::migration::all();
        let before = names.iter().position(|one| one.name() == "m0009_image_dimensions").unwrap();
        migrator(before).up(&database).await.unwrap();
        insert(&database, "logo.png", false).await;
        let all = autoxide_testkit::all_tenants(&database);
        let unknown = "SELECT COUNT(*) FROM files_file WHERE width IS NULL AND height IS NULL";
        migrator(before + 1).up(&database).await.unwrap();
        assert_eq!(all.read().sql(unknown).all::<(i64,)>().await.unwrap(), [(1,)]);
        migrator(before + 1).down(&database, "files", 1).await.unwrap();
        assert!(all.read().sql(unknown).all::<(i64,)>().await.is_err());
        migrator(before + 1).up(&database).await.unwrap();
        assert_eq!(all.read().sql(unknown).all::<(i64,)>().await.unwrap(), [(1,)]);
    })
    .await
    .unwrap();
}

/// Migration `m0010`, `m0011`: liên kết có sẵn không mượn, không phải giữ; chứng cứ là bảng mới; `down` gỡ hẳn, `up` lại
/// chạy được (cả hai database).
#[tokio::test]
async fn file_phai_giu_va_chung_cu_len_xuong_duoc() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(9).up(&database).await.unwrap();
        let file = insert(&database, "logo.png", false).await;
        let all = autoxide_testkit::all_tenants(&database);
        let transaction = all.begin_write().await.unwrap();
        transaction
            .sql(
                "INSERT INTO files_attachments (tenant_id, record, file_id, created_at) \
                 VALUES (:t, 'shop.order:1', :id, :at)",
            )
            .bind("t", Uuid::now_v7())
            .bind("id", file)
            .bind("at", Timestamp::now())
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let plain =
            "SELECT COUNT(*) FROM files_attachments WHERE kept IS NULL AND borrowed IS NULL";
        let evidence = "SELECT COUNT(*) FROM files_evidence";
        for _ in 0..2 {
            migrator(11).up(&database).await.unwrap();
            assert_eq!(all.read().sql(plain).all::<(i64,)>().await.unwrap(), [(1,)]);
            assert_eq!(all.read().sql(evidence).all::<(i64,)>().await.unwrap(), [(0,)]);
            migrator(11).down(&database, "files", 2).await.unwrap();
            for gone in [plain, evidence] {
                assert!(all.read().sql(gone).all::<(i64,)>().await.is_err(), "{gone}");
            }
        }
    })
    .await
    .unwrap();
}

/// Migration `m0013`: chứng cứ có sẵn giữ nguyên, chưa chờ lần quét nào; `down` rồi `up` lại chạy được (cả hai database).
#[tokio::test]
async fn chung_cu_co_san_chua_cho_lan_quet_nao() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        migrator(12).up(&database).await.unwrap();
        let id = Uuid::now_v7();
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        write
            .sql(
                "INSERT INTO files_evidence (tenant_id, id, record, file_id, name, content_type, size, sha256, \
                 scan_status, file_created_at, created_at) VALUES (:tid, :id, 'blog.case:1', :file, 'a.txt', \
                 'text/plain', 1, 'ab', 'pending_scan', :at, :at)",
            )
            .bind("tid", Uuid::now_v7())
            .bind("id", id)
            .bind("file", Uuid::now_v7())
            .bind("at", Timestamp::now())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let rows = async || {
            autoxide_testkit::all_tenants(&database)
                .read()
                .sql("SELECT id, scan_status, scan_id FROM files_evidence")
                .all::<(Uuid, String, Option<Uuid>)>()
                .await
                .unwrap()
        };
        migrator(13).up(&database).await.unwrap();
        assert_eq!(rows().await, [(id, "pending_scan".to_owned(), None)]);
        migrator(13).down(&database, "files", 1).await.unwrap();
        migrator(13).up(&database).await.unwrap();
        assert_eq!(rows().await, [(id, "pending_scan".to_owned(), None)]);
    })
    .await
    .unwrap();
}

/// Migration `m0015`: file, ảnh và liên kết có sẵn còn nguyên, chưa có chữ thay ảnh hay nhãn, và nằm trong danh sách chờ đo kích thước;
/// file cũ đọc, gắn nhãn, đo được ngay bằng code hiện tại. `down` trả đúng schema bản trước, `up` lại chạy được (cả hai database).
#[tokio::test]
async fn thu_vien_anh_nang_tu_ban_co_file_cu() {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::tenancy::TenantContext;

    use autoxide_kernel::unstable::storage::Storage as _;
    use futures_util::StreamExt as _;

    use crate::entity::{AttachmentRow, FileRow, LabelRow};

    let image = crate::variants::render::tests::png(60, 40, false);
    let all: Vec<&str> = crate::migration::all().iter().map(|one| one.name()).collect();
    let before = all.iter().position(|one| *one == "m0015_media_library").unwrap();
    let seed = async |database: &Database| {
        let tenant = TenantContext::default_on(database.clone());
        let file = insert_for(database, tenant.id().as_uuid(), "logo.png", false).await;
        let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let size = format!("UPDATE files_file SET size = {} WHERE id = :id", image.len());
        for sql in [
            size.as_str(),
            "UPDATE files_file SET content_type = 'image/png', search_text = ' logo png ' WHERE id = :id",
            "INSERT INTO files_attachments (tenant_id, record, file_id, created_at) \
             SELECT tenant_id, 'shop.order:1', id, created_at FROM files_file WHERE id = :id",
        ] {
            transaction.sql(sql).bind("id", file).execute().await.unwrap();
        }
        transaction.commit().await.unwrap();
        file
    };
    let check = async |database: &Database, file: &Uuid| {
        let tenant = TenantContext::default_on(database.clone());
        let read = tenant.db().read_latest();
        let row =
            read.find::<FileRow>().filter(FileRow::ID.eq(*file)).one().await.unwrap().unwrap();
        assert_eq!((row.name.as_str(), row.measured), ("logo.png", None));
        // Lần hai (lùi rồi nâng lại): bản trước đã có cột kích thước nên số đo ở lần đầu còn nguyên, chỉ việc đánh dấu lại.
        let unknown = row.width.is_none();
        assert!(row.alt_text.is_none() && crate::labels::labels_of(&row).is_empty());
        assert_eq!(read.find::<LabelRow>().count().await.unwrap(), 0);
        assert_eq!(read.find::<AttachmentRow>().count().await.unwrap(), 1);
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let place = crate::store::ObjectStorage::open(&crate::config::Backend::Local { dir });
        let outbox = autoxide_kernel::event::Outbox::standalone("files", crate::events::all());
        let limits = crate::testing::no_limits();
        let place = std::sync::Arc::new(place.unwrap());
        let files = crate::service::FileService::new(place, outbox, limits);
        let boss = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        let label = ["logo".to_owned()];
        files.change_labels(&tenant, &boss, *file, &label, &[]).await.unwrap();
        // Nội dung lưu từ bản trước: lượt dọn đầu tiên đọc ra kích thước, lượt sau không còn gì.
        let content = futures_util::stream::iter([Ok(image.clone().into())]).boxed();
        files.store(&tenant).put(&row.storage_key(), content).await.unwrap();
        let tenants = crate::testing::tenants(database);
        let every = autoxide_testkit::all_tenants(database);
        let done = u64::from(unknown);
        let sweep = || {
            let started = std::time::Instant::now();
            files.sweep_unmeasured(&tenants, &every, started, Timestamp::now())
        };
        assert_eq!(sweep().await.unwrap().done, done);
        assert_eq!(sweep().await.unwrap().done, 0);
        let found = read.find::<FileRow>().filter(FileRow::ID.eq(*file));
        let row = found.one().await.unwrap().unwrap();
        assert_eq!((row.width, row.height, row.measured), (Some(60), Some(40), Some(true)));
    };
    TestDatabase::run_upgrade(crate::module(), &all[..before], seed, check).await.unwrap();
}
