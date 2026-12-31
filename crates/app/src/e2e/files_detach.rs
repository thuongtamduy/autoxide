//! Bản ghi của module khác bị xoá thì `files` tự gỡ file gắn vào nó, trên chương trình nối dây thật (cả SQLite và
//! Postgres): đường registry → outbox → `files` nhận event vòng đời `Removed` → gỡ liên kết, thôi công khai.
//!
//! Binary không có module thật nào khai event `Removed` hay gắn file vào bản ghi, nên bài thêm một module thử
//! `e2e_records` (chỉ trong test) làm đúng việc một module nghiệp vụ của người dùng sẽ làm: khai
//! `Manifest::resource_events`, ghi event `Removed` qua outbox, gắn file qua `dyn Attachments`. Module thử không có
//! bảng bản ghi riêng (chỉ hàng đợi event; "bản ghi" là khoá `e2e_records.record:<id>`), nên "xoá bản ghi" ở đây chỉ
//! là ghi event `Removed`.
//!
//! Bài thứ hai: file mà chủ đã xoá tài khoản (vẫn được giữ vì còn bản ghi giữ) thì vào thùng rác ngay khi bản ghi cuối
//! cùng giữ nó bị xoá.

use std::sync::Arc;
use std::time::{Duration, Instant};

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_files::api::{Attachments, NewFile, RecordFiles, RecordKey};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{ResourceChange, ResourceEvent};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Serialize;
use uuid::Uuid;

use super::file_upload::upload;

const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const KIND: &str = "e2e_records.record";

// --- Module thử ---------------------------------------------------------------------------------------------------

#[derive(Debug, Serialize, Schema)]
struct RecordRef {
    /// The record's id.
    id: Uuid,
}

/// Payload `Change<RecordRef>`: `before` là bản ghi vừa xoá.
#[derive(Debug, Serialize, Schema)]
struct RecordDeleted(Change<RecordRef>);

impl Event for RecordDeleted {
    const NAME: &'static str = "e2e_records.record_deleted";
}

const RECORD_DELETED: EventInfo = EventInfo::of::<RecordDeleted>("A record was deleted.");

const HELPERS: &[HelperTable] = &[HelperTable::Events];

struct Create;

impl autoxide_kernel::migration::Migration for Create {
    fn name(&self) -> &'static str {
        "m0001_create_record"
    }

    fn up(&self, plan: &mut Plan) {
        // Chỉ hàng đợi event: `#[derive(Record)]` đòi crate tên `autoxide-<module>`, mà crate `autoxide` không phải
        // module, nên bản ghi thử không có bảng riêng — "bản ghi" chỉ là khoá `e2e_records.record:<id>` mà event nêu.
        helper_tables(plan, "e2e_records", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "e2e_records", HELPERS);
    }
}

fn migrations() -> Vec<Box<dyn autoxide_kernel::migration::Migration>> {
    vec![Box::new(Create)]
}

/// Điều module thử công bố cho test (như một service của module nghiệp vụ).
#[async_trait::async_trait]
trait Records: Send + Sync {
    /// Xoá bản ghi và ghi event `Removed` cùng một transaction.
    async fn delete(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error>;

    /// File module tự lưu trên bản ghi của mình.
    fn files(&self) -> &RecordFiles;
}

struct RecordService {
    outbox: Outbox,
    files: RecordFiles,
}

#[async_trait::async_trait]
impl Records for RecordService {
    async fn delete(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let event = RecordDeleted(Change::deleted(RecordRef { id }));
        let subject = Some(format!("{KIND}:{id}"));
        self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        transaction.commit().await
    }

    fn files(&self) -> &RecordFiles {
        &self.files
    }
}

struct RecordsModule;

impl Module for RecordsModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("e2e_records", "Test module: records that can be deleted.")
            .depends_on(["files"])
            .migrations(migrations)
            .events([RECORD_DELETED])
            .resource_events([ResourceEvent::new(
                RecordDeleted::NAME,
                KIND,
                ResourceChange::Removed,
            )])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let files = RecordFiles::new(context);
        context.provide::<dyn Records>(Arc::new(RecordService { outbox: context.kernel()?, files }))
    }
}

// --- Bài test -----------------------------------------------------------------------------------------------------

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-detach-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("other")
        .user("ada", ADA, &["files.upload", "files.share", "files.share_permanent"])
        .user_in("other", "bob", BOB, &["files.upload"])
        .module(autoxide_files::module())
        .module(RecordsModule)
        .build()
        .await
        .unwrap()
}

fn ada() -> Principal {
    Principal::new(Uuid::from_u128(ADA), ["files.upload".to_owned()])
}

async fn upload_file(app: &TestApp, token: &str, name: &str) -> Uuid {
    let (status, body) = upload(app, token, name, "text/plain", name.as_bytes()).await;
    assert_eq!(status, StatusCode::OK.as_u16(), "{body}");
    body["data"]["file"]["id"].as_str().unwrap().parse().unwrap()
}

fn bob() -> Principal {
    Principal::new(Uuid::from_u128(BOB), ["files.upload".to_owned()])
}

async fn attached(
    attachments: &dyn Attachments,
    tenant: &TenantContext,
    record: &RecordKey,
) -> Vec<Uuid> {
    let page = attachments.list(tenant, record, &PageRequest::first(50, Order::Asc)).await.unwrap();
    page.data.into_iter().map(|file| file.id).collect()
}

/// Chờ tới hạn (không ngủ cố định): chạy dispatcher (giao event) và job tới khi `done` đúng.
async fn until(app: &TestApp, what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let dispatcher = app.modules().dispatcher().unwrap();
    loop {
        dispatcher.run_once().await.unwrap();
        app.run_jobs().await.unwrap();
        if done().await {
            return;
        }
        assert!(Instant::now() < deadline, "quá hạn chờ: {what}");
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn xoa_ban_ghi_thi_files_go_file_gan_vao_no() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let records = app.api::<dyn Records>().unwrap();
        let attachments = app.api::<dyn Attachments>().unwrap();
        let tenant = app.default_tenant();
        let other = app.tenant("other").await.unwrap();
        let key = |id: Uuid| RecordKey::new(KIND, id).unwrap();

        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        let only = upload_file(&app, "ada", "only.txt").await;
        let both = upload_file(&app, "ada", "both.txt").await;
        for (record, file) in [(first, only), (first, both), (second, both)] {
            attachments.attach(&tenant, &ada(), &key(record), file).await.unwrap();
        }
        // Khách khác: bản ghi mang CÙNG khoá `first` nhưng ở khách `other`, với file của khách đó.
        let theirs = upload_file(&app, "bob", "theirs.txt").await;
        attachments.attach(&other, &bob(), &key(first), theirs).await.unwrap();
        assert_eq!(attached(&*attachments, &tenant, &key(first)).await.len(), 2);
        let mut public = Vec::new();
        for file in [only, both] {
            let path = format!("/api/v1/files/{file}/public");
            let answer = app.put(&path).token("ada").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            public.push(answer.json()["data"]["url"].as_str().unwrap().to_owned());
        }

        // Xoá bản ghi `first`: event `Removed` đi qua outbox tới `files`.
        records.delete(&tenant, first).await.unwrap();
        until(&app, "files gỡ file khỏi bản ghi đã xoá", async || {
            attached(&*attachments, &tenant, &key(first)).await.is_empty()
        })
        .await;

        // File vẫn của Ada (người tải còn tài khoản nên không vào thùng rác), mở được như trước.
        for file in [only, both] {
            let answer =
                app.get(&format!("/api/v1/files/{file}")).token("ada").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }
        // Người chưa đăng nhập: file không còn bản ghi nào giữ thì thôi mở ở địa chỉ công khai, file còn thì vẫn mở.
        for (url, status) in public.iter().zip([StatusCode::NOT_FOUND, StatusCode::OK]) {
            assert_eq!(app.get(url).send().await.unwrap().status_code(), status);
        }
        // File còn gắn bản ghi khác thì không bị đụng.
        assert_eq!(attached(&*attachments, &tenant, &key(second)).await, [both]);
        // Khách khác không bị ảnh hưởng.
        assert_eq!(attached(&*attachments, &other, &key(first)).await, [theirs]);

        // Xoá lần nữa (event đến lại, hay bản ghi không còn file): không lỗi, không đổi gì.
        records.delete(&tenant, first).await.unwrap();
        records.delete(&tenant, second).await.unwrap();
        until(&app, "bản ghi thứ hai cũng được gỡ", async || {
            attached(&*attachments, &tenant, &key(second)).await.is_empty()
        })
        .await;
        assert_eq!(attached(&*attachments, &other, &key(first)).await, [theirs]);
    })
    .await
    .unwrap();
}

/// Chủ file xoá tài khoản: file còn bản ghi giữ thì được giữ (mất dấu chủ); bản ghi cuối cùng giữ nó bị xoá thì file
/// vào thùng rác (không khôi phục được vì không còn chủ). File còn bản ghi khác giữ thì vẫn sống.
#[tokio::test]
async fn file_mo_coi_sau_khi_chu_xoa_tai_khoan_vao_thung_rac_khi_het_ban_ghi_giu() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-orphan-{}", Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .principal("staff", Principal::with_all_permissions(Uuid::from_u128(1)));
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.module(RecordsModule).build().await.unwrap();
        let tenant = app.default_tenant();
        let accounts = app.api::<dyn Accounts>().unwrap();
        let password = "a long enough password for leaving";
        let owner = NewAccount::new("owner@example.com".to_owned(), "Owner".to_owned())
            .password(Some(password.to_owned()))
            .admin(true);
        let owner = accounts.create(&tenant, owner).await.unwrap().id;
        // Quản trị viên khác, đã bật MFA: role `admin` đòi MFA nên người hợp lệ cuối cùng không xoá được; phải còn một người
        // như vậy thì mới xoá được chủ file.
        let keeper = NewAccount::new("keeper@example.com".to_owned(), "Keeper".to_owned())
            .password(Some(password.to_owned()))
            .admin(true);
        accounts.create(&tenant, keeper).await.unwrap();
        let slug = tenant.slug().to_owned();
        super::usable::kit::admin_login_in(&app, &slug, "keeper@example.com", password).await;
        let token =
            super::usable::kit::admin_login_in(&app, &slug, "owner@example.com", password).await;

        let records = app.api::<dyn Records>().unwrap();
        let attachments = app.api::<dyn Attachments>().unwrap();
        let key = |id: Uuid| RecordKey::new(KIND, id).unwrap();
        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        let only = upload_file(&app, &token, "only.txt").await;
        let both = upload_file(&app, &token, "both.txt").await;
        let principal = Principal::new(owner, ["files.upload".to_owned()]);
        for (record, file) in [(first, only), (first, both), (second, both)] {
            attachments.attach(&tenant, &principal, &key(record), file).await.unwrap();
        }

        // Chủ xoá tài khoản: file còn bản ghi giữ nên vẫn sống, chưa vào thùng rác.
        let answer =
            app.delete(&format!("/api/v1/auth/users/{owner}")).token("staff").send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
        let in_trash = async |file: Uuid| {
            let page = app.get("/api/v1/files/trash").token("staff").send().await.unwrap();
            assert_eq!(page.status_code(), StatusCode::OK, "{}", page.text());
            page.json()["data"].as_array().unwrap().iter().any(|item| {
                item["file"]["id"].as_str().and_then(|id| id.parse::<Uuid>().ok()) == Some(file)
            })
        };
        until(&app, "tài khoản xoá xong, file vẫn gắn bản ghi", async || {
            let answer =
                app.get(&format!("/api/v1/auth/users/{owner}")).token("staff").send().await;
            answer.unwrap().status_code() == StatusCode::NOT_FOUND
        })
        .await;
        assert!(!in_trash(only).await && !in_trash(both).await);

        // Bản ghi `first` bị xoá: `only` hết bản ghi giữ → thùng rác; `both` còn `second` giữ → vẫn sống.
        records.delete(&tenant, first).await.unwrap();
        until(&app, "file không còn bản ghi giữ vào thùng rác", async || {
            in_trash(only).await
        })
        .await;
        assert!(!in_trash(both).await);

        // Bản ghi cuối `second` bị xoá: `both` cũng vào thùng rác.
        records.delete(&tenant, second).await.unwrap();
        until(&app, "file thứ hai vào thùng rác khi hết bản ghi giữ", async || {
            in_trash(both).await
        })
        .await;
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Với module tài khoản thật: người tải lên của file module tự lưu phải thuộc khách này. ID gõ tay, và tài khoản của khách khác không có quyền
/// vào đây, bị từ chối: lưu dưới ID đó thì file mất theo tài khoản của một người lạ.
#[tokio::test]
async fn nguoi_tai_len_phai_co_tai_khoan_o_khach() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-uploader-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .tenant("other")
            .module(autoxide_mail::module())
            .module(autoxide_auth::module())
            .module(autoxide_files::module())
            .module(RecordsModule)
            .build()
            .await
            .unwrap();
        let (tenant, other) = (app.default_tenant(), app.tenant("other").await.unwrap());
        let accounts = app.api::<dyn Accounts>().unwrap();
        let account = async |tenant: &TenantContext| {
            let new = NewAccount::new("lan@example.com".to_owned(), "Lan".to_owned());
            accounts.create(tenant, new).await.unwrap().id
        };
        let (lan, stranger) = (account(&tenant).await, account(&other).await);
        let records = app.api::<dyn Records>().unwrap();
        let record = RecordKey::new(KIND, Uuid::now_v7()).unwrap();
        for (user, accepted) in [(lan, true), (stranger, false), (Uuid::now_v7(), false)] {
            let file = NewFile::new(user.to_string(), "invoice.txt", "text/plain", "x".to_owned());
            let file = file.uploaded_by(user);
            match records.files().store(&tenant, Actor::system(), &record, file).await {
                Ok(_) => assert!(accepted, "{user}"),
                Err(error) => {
                    assert_eq!((error.code(), accepted), ("files.uploader_unknown", false));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
