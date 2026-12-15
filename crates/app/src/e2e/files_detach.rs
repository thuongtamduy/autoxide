//! Bản ghi của module khác bị xoá thì `files` tự gỡ file gắn vào nó, trên chương trình nối dây thật (cả SQLite và
//! Postgres): đường registry → outbox → `files` nhận event vòng đời `Removed` → gỡ liên kết.
//!
//! Binary không có module thật nào khai event `Removed` hay gắn file vào bản ghi, nên bài thêm một module thử
//! `e2e_records` (chỉ trong test; không có bảng bản ghi riêng, xem migration) làm đúng việc một module nghiệp vụ của người dùng sẽ làm: bảng riêng, khai
//! `Manifest::resource_events`, xoá bản ghi và ghi event `Removed` cùng transaction, gắn file qua `dyn Attachments`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use autoxide_files::api::{Attachments, RecordKey};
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
}

struct RecordService {
    outbox: Outbox,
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
        context.provide::<dyn Records>(Arc::new(RecordService { outbox: context.kernel()? }))
    }
}

// --- Bài test -----------------------------------------------------------------------------------------------------

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-detach-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("other")
        .user("ada", ADA, &["files.upload"])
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
