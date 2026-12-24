//! Test của `api::RecordFiles` trên app thật (cả hai database), với một module `blog` dựng nó từ context như module ở
//! repo riêng: qua HTTP bởi người không có quyền gì ở `files`, khách chỉ đọc (người vận hành đặt hay do gói), trong job,
//! khi module chủ tắt và khi cả `files` cũng tắt.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{NoContent, Path, State, endpoint};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, TestResponse};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::api::{Attachments, RecordFiles, RecordKey, Stopped, Which};
use crate::testing::upload_http;

/// Chỗ module `blog` để lại thứ nó dựng từ context, cho test gọi.
#[derive(Clone, Default)]
struct Slot {
    files: Arc<Mutex<Option<RecordFiles>>>,
    queue: Arc<Mutex<Option<JobQueue>>>,
    /// Job gỡ file hỏng hai lần đầu: lần một trước khi gọi `withdraw`, lần hai ngay sau khi gọi xong.
    flaky: bool,
}

impl Slot {
    fn files(&self) -> RecordFiles {
        self.files.lock().unwrap().clone().unwrap()
    }
}

struct Blog(Slot);

fn article(id: Uuid) -> RecordKey {
    RecordKey::new("blog.article", id).unwrap()
}

/// Withdraw an article on request.
#[endpoint(
    delete,
    path = "/articles/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the article.")),
    responses((status = 204, description = "Withdrawn."))
)]
async fn withdraw_article(
    State(files): State<RecordFiles>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    files.withdraw(&tenant, Actor::from(&principal), &article(id), Which::All).await?;
    Ok(NoContent)
}

/// Hide an article after a complaint.
#[endpoint(
    put,
    path = "/articles/{id}/hidden",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the article.")),
    responses((status = 204, description = "Hidden."))
)]
async fn hide_article(
    State(files): State<RecordFiles>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    files.hide(&tenant, Actor::from(&principal), &article(id), Which::All).await?;
    Ok(NoContent)
}

#[derive(Serialize, Deserialize)]
struct Erase {
    article: Uuid,
}

impl Job for Erase {
    const KIND: &'static str = "blog.erase";
}

struct EraseHandler {
    files: RecordFiles,
    flaky: bool,
}

#[autoxide_kernel::async_trait]
impl JobHandler for EraseHandler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let input: Erase = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job.tenant.as_ref().ok_or_else(|| Error::internal("no tenant"))?;
        let record = article(input.article);
        if self.flaky && job.attempt == 1 {
            return Err(Error::internal("the database went away"));
        }
        self.files.withdraw(tenant, Actor::system(), &record, Which::All).await?;
        if self.flaky && job.attempt == 2 {
            return Err(Error::internal("the worker stopped"));
        }
        Ok(())
    }
}

impl Module for Blog {
    fn manifest(&self) -> Manifest {
        Manifest::new("blog", "Test module: articles with files.").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| helper_tables(plan, "blog", &[HelperTable::Jobs]),
                |plan| drop_helper_tables(plan, "blog", &[HelperTable::Jobs]),
            )]
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let files = RecordFiles::new(context);
        *self.0.files.lock().unwrap() = Some(files.clone());
        *self.0.queue.lock().unwrap() = Some(context.kernel()?);
        let erase = JobRegistration::new(
            Erase::KIND,
            Arc::new(EraseHandler { files: files.clone(), flaky: self.0.flaky }),
        );
        context.job(erase.allowed_while_read_only())?;
        let routes = autoxide_kernel::routes![withdraw_article, hide_article].with_state(files);
        context.routes(routes.allowed_while_read_only())
    }

    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        *self.0.files.lock().unwrap() = Some(RecordFiles::dormant(context));
        Ok(())
    }
}

/// Gói bật `blog`, chuyển sang chỉ đọc được giữa chừng.
#[derive(Default)]
struct Plan {
    locked: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::default().enable_module("blog");
        if self.locked.load(Ordering::SeqCst) {
            plan.access = TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// App chưa có module nào: khách `acme`, người vận hành, Ada (tải lên, công khai) và nhân viên không có quyền ở `files`.
fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("acme")
        .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
        .user_in("acme", "ada", 0xada, &["files.upload", "files.share", "files.share_permanent"])
        .user_in("acme", "clerk", 0xc1e, &[])
}

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::ImageBuffer::from_fn(600, 400, |x, _| image::Rgb([x as u8, 1, 2]))
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// Chạy job tới khi hàng đợi hết việc.
async fn drain(app: &TestApp) {
    for _ in 0..30 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("the job queue did not empty");
}

fn code(answer: &TestResponse) -> (StatusCode, Option<String>) {
    (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
}

fn not_public() -> (StatusCode, Option<String>) {
    (StatusCode::NOT_FOUND, Some("files.public_file_not_found".to_owned()))
}

/// Ada tải một ảnh lên, gắn vào bài `article` và công khai: (ID file, địa chỉ công khai).
async fn published(app: &TestApp, id: Uuid) -> (Uuid, String) {
    let (status, body) = upload_http(app, "ada", "photo.png", "image/png", &png()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let file: Uuid = body["data"]["file"]["id"].as_str().unwrap().parse().unwrap();
    let ada = Principal::new(Uuid::from_u128(0xada), ["files.upload".to_owned()]);
    let tenant = app.tenant("acme").await.unwrap();
    let attachments = app.api::<dyn Attachments>().unwrap();
    attachments.attach(&tenant, &ada, &article(id), file).await.unwrap();
    let path = format!("/api/v1/files/{file}/public");
    let answer = app.put(&path).token("ada").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    let url = answer.json()["data"]["url"].as_str().unwrap().to_owned();
    assert_eq!(app.get(&url).send().await.unwrap().status_code(), StatusCode::OK);
    (file, url)
}

/// Người không có quyền nào ở `files` gỡ bài: địa chỉ công khai, ảnh thu nhỏ và link chia sẻ bị từ chối ngay, cả với
/// trình duyệt hỏi lại bản đã có; câu trả lời không được cache giữ. Link tải có chữ ký chạy tới hết hạn.
#[tokio::test]
async fn mo_bang_http_bi_tu_choi_sau_khi_bo() {
    TestDatabase::run(async |test| {
        let slot = Slot::default();
        let app = builder(test)
            .module(crate::module())
            .module(Blog(slot))
            .build()
            .await
            .unwrap();
        for hide in [false, true] {
            let id = Uuid::now_v7();
            let (file, url) = published(&app, id).await;
            drain(&app).await;
            let thumbnail = format!("{url}?variant=256");
            let mut etags = Vec::new();
            for address in [&url, &thumbnail] {
                let answer = app.get(address).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK);
                etags.push(answer.header("etag").to_owned());
            }
            let links = format!("/api/v1/files/{file}/share-links");
            let body = json!({"permanent": true});
            let shared = app.post(&links).token("ada").json(body).send().await.unwrap();
            assert_eq!(shared.status_code(), StatusCode::CREATED, "{}", shared.text());
            let shared = shared.json()["data"]["url"].as_str().unwrap().to_owned();
            let signed = format!("/api/v1/files/{file}/download-url");
            let signed = app.get(&signed).token("ada").send().await.unwrap();
            let signed = signed.json()["data"]["url"].as_str().unwrap().to_owned();
            assert_eq!(app.get(&shared).send().await.unwrap().status_code(), StatusCode::OK);

            // Nhân viên không có quyền ở `files`: đường của người dùng từ chối, đường của module làm được.
            let direct = format!("/api/v1/files/{file}/public");
            let direct = app.delete(&direct).token("clerk").send().await.unwrap();
            assert_eq!(direct.status_code(), StatusCode::FORBIDDEN);
            let path = format!("/api/v1/blog/articles/{id}");
            let answer = if hide {
                app.put(&format!("{path}/hidden")).token("clerk").send().await.unwrap()
            } else {
                app.delete(&path).token("clerk").send().await.unwrap()
            };
            assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());

            for (address, etag) in [&url, &thumbnail].into_iter().zip(&etags) {
                let refused = app.get(address).send().await.unwrap();
                assert_eq!(code(&refused), not_public());
                assert_eq!(refused.header("cache-control"), "no-store");
                let again = app.get(address).header("if-none-match", etag).send().await.unwrap();
                assert_eq!(code(&again), not_public());
            }
            let refused = app.get(&shared).send().await.unwrap().status_code();
            assert_eq!(refused, if hide { StatusCode::NOT_FOUND } else { StatusCode::GONE });
            assert_eq!(app.get(&signed).send().await.unwrap().status_code(), StatusCode::OK);
            // Người tải lên thấy vì sao, và không tự mở lại được khi bản ghi đang ẩn.
            let own = app.get(&format!("/api/v1/files/{file}")).token("ada").send().await.unwrap();
            assert_eq!(own.json()["data"]["withheld_at"].is_string(), hide, "{}", own.text());
            let put = app.put(&format!("/api/v1/files/{file}/public")).token("ada");
            let put = put.send().await.unwrap().status_code();
            assert_eq!(put, if hide { StatusCode::CONFLICT } else { StatusCode::OK });
        }
        // Event ghi người đã làm.
        let tenant = app.tenant("acme").await.unwrap();
        let actors = autoxide_testkit::all_tenants(tenant.database())
            .read()
            .sql("SELECT actor_user_id FROM files_events WHERE name IN ('files.file_unpublished', 'files.file_hidden')")
            .all::<(Option<Uuid>,)>()
            .await
            .unwrap();
        assert_eq!(actors, [(Some(Uuid::from_u128(0xc1e)),), (Some(Uuid::from_u128(0xc1e)),)]);
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc, do người vận hành đặt hay do gói: route và job module đánh dấu vẫn gỡ được (job không có người gọi).
#[tokio::test]
async fn khach_chi_doc_van_bo_va_an_duoc() {
    TestDatabase::run(async |test| {
        let (slot, plan) = (Slot::default(), Arc::new(Plan::default()));
        let app = builder(test)
            .provide::<dyn Entitlements>(plan.clone())
            .module(crate::module())
            .module(Blog(slot.clone()))
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let read_only = async |on: bool| {
            let path = format!("/api/v1/kernel/tenants/{}", tenant.id());
            let body = json!({"read_only": on});
            let answer = app.patch(&path).token("platform").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        for by_plan in [false, true] {
            let ids = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
            let mut urls = Vec::new();
            for id in ids {
                urls.push(published(&app, id).await.1);
            }
            if by_plan {
                plan.locked.store(true, Ordering::SeqCst);
            } else {
                read_only(true).await;
            }
            let withdraw = format!("/api/v1/blog/articles/{}", ids[0]);
            let hide = format!("/api/v1/blog/articles/{}/hidden", ids[1]);
            for request in [app.delete(&withdraw), app.put(&hide)] {
                let answer = request.token("clerk").send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());
            }
            let queue = slot.queue.lock().unwrap().clone().unwrap();
            let transaction = tenant.db().begin_write().await.unwrap();
            let job = Erase { article: ids[2] };
            queue.enqueue(&transaction, &tenant, &job, EnqueueOptions::default()).await.unwrap();
            transaction.commit().await.unwrap();
            drain(&app).await;
            for url in &urls {
                let refused = app.get(url).send().await.unwrap();
                assert_eq!(code(&refused), not_public(), "by plan: {by_plan}");
            }
            if by_plan {
                plan.locked.store(false, Ordering::SeqCst);
            } else {
                read_only(false).await;
            }
        }
    })
    .await
    .unwrap();
}

/// Transaction của module đã commit mà lệnh gỡ hỏng: job xếp CÙNG transaction chạy lại tới khi xong, gọi hai lần cũng chỉ
/// đóng một lần.
#[tokio::test]
async fn goi_lai_tu_job_sau_khi_da_commit() {
    TestDatabase::run(async |test| {
        let slot = Slot { flaky: true, ..Slot::default() };
        let app =
            builder(test).module(crate::module()).module(Blog(slot.clone())).build().await.unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let id = Uuid::now_v7();
        let (_, url) = published(&app, id).await;
        drain(&app).await;
        app.clock().set(app.clock().now());
        let queue = slot.queue.lock().unwrap().clone().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        let job = Erase { article: id };
        queue.enqueue(&transaction, &tenant, &job, EnqueueOptions::default()).await.unwrap();
        transaction.commit().await.unwrap();
        for open in [true, false, false] {
            drain(&app).await;
            let status = app.get(&url).send().await.unwrap().status_code();
            assert_eq!(status, if open { StatusCode::OK } else { StatusCode::NOT_FOUND });
            app.clock().advance(autoxide_kernel::time::Duration::from_hours(1));
        }
        let all = autoxide_testkit::all_tenants(tenant.database());
        for sql in [
            "SELECT COUNT(*) FROM files_events WHERE name = 'files.file_unpublished'",
            "SELECT COUNT(*) FROM files_events WHERE name = 'files.file_detached'",
        ] {
            assert_eq!(all.read().sql(sql).all::<(i64,)>().await.unwrap(), [(1,)], "{sql}");
        }
    })
    .await
    .unwrap();
}

/// Tải file công khai vẫn một câu đọc trên bảng của `files`: dấu ẩn nằm ngay trên dòng file.
#[tokio::test]
async fn tai_cong_khai_khong_them_cau_doc() {
    TestDatabase::run(async |test| {
        let app = builder(test).module(crate::module()).build().await.unwrap();
        let (_, url) = published(&app, Uuid::now_v7()).await;
        let (answer, statements) = app.statements(app.get(&url).send()).await;
        assert_eq!(answer.unwrap().status_code(), StatusCode::OK);
        let ours: Vec<&String> = statements.iter().filter(|sql| sql.contains("files_")).collect();
        assert_eq!(ours.len(), 1, "{ours:?}");
        assert!(ours[0].contains("files_file"), "{ours:?}");
    })
    .await
    .unwrap();
}

/// Module chủ đang tắt, `files` chạy: gỡ được, event có như thường, HTTP bị từ chối.
#[tokio::test]
async fn module_chu_dang_tat_van_bo_duoc() {
    TestDatabase::run(async |test| {
        let slot = Slot::default();
        let app = builder(test)
            .module(crate::module())
            .module_turned_off(Blog(slot.clone()))
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let id = Uuid::now_v7();
        let (file, url) = published(&app, id).await;
        let files = slot.files();
        let result = files.withdraw(&tenant, Actor::system(), &article(id), Which::All).await;
        assert_eq!(result.unwrap().stopped, [file]);
        assert_eq!(code(&app.get(&url).send().await.unwrap()), not_public());
        let sql = "SELECT COUNT(*) FROM files_events WHERE name = 'files.file_unpublished'";
        let all = autoxide_testkit::all_tenants(tenant.database());
        assert_eq!(all.read().sql(sql).all::<(i64,)>().await.unwrap(), [(1,)]);
        // Vẫn chỉ bản ghi của chính nó.
        let foreign = RecordKey::new("shop.product", id).unwrap();
        assert!(files.withdraw(&tenant, Actor::system(), &foreign, Which::All).await.is_err());
    })
    .await
    .unwrap();
}

/// Cả module chủ và `files` cùng tắt: khách chưa từng có bảng của `files` thì không có gì để làm (không lỗi); có bảng
/// thì gỡ thẳng ở đó, để bật lại `files` thì file không công khai trở lại; không ghi event (không ai giao). Module chủ
/// bật mà `files` tắt (module dùng `files` khi có) cũng vậy.
#[tokio::test]
async fn files_tat_van_bo_duoc() {
    for owner_on in [false, true] {
        files_turned_off(owner_on).await;
    }
}

async fn files_turned_off(owner_on: bool) {
    TestDatabase::run(async |test| {
        let slot = Slot::default();
        let app = builder(test).module_turned_off(crate::module());
        let app = if owner_on {
            app.module(Blog(slot.clone()))
        } else {
            app.module_turned_off(Blog(slot.clone()))
        };
        let app = app.build().await.unwrap();
        let tenant = app.default_tenant();
        let (files, record, file) = (slot.files(), article(Uuid::now_v7()), Uuid::now_v7());
        let actor = Actor::system();
        let nothing = Stopped { not_attached: vec![file], ..Stopped::default() };
        let which = Which::Only(&[file]);
        assert_eq!(files.withdraw(&tenant, actor, &record, which).await.unwrap(), nothing);
        assert_eq!(files.hide(&tenant, actor, &record, which).await.unwrap(), nothing);
        assert_eq!(files.show(&tenant, actor, &record, which).await.unwrap().not_attached, [file]);

        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let all = autoxide_testkit::all_tenants(app.database());
        let transaction = all.begin_write().await.unwrap();
        for sql in [
            "INSERT INTO files_file (tenant_id, id, owner_id, name, content_type, size, sha256, created_at, \
             updated_at, search_text, scan_status, published_at) VALUES (:t, :id, :id, 'a', 'text/plain', 1, 'ab', \
             :at, :at, '', 'unscanned', :at)",
            "INSERT INTO files_attachments (tenant_id, record, file_id, created_at) VALUES (:t, :r, :id, :at)",
        ] {
            let query = transaction
                .sql(sql)
                .bind("t", tenant.id().as_uuid())
                .bind("id", file)
                .bind("r", record.as_str().to_owned())
                .bind("at", autoxide_kernel::time::Timestamp::now());
            query.execute().await.unwrap();
        }
        transaction.commit().await.unwrap();
        assert_eq!(files.hide(&tenant, actor, &record, Which::All).await.unwrap().stopped, [file]);
        assert_eq!(files.show(&tenant, actor, &record, Which::All).await.unwrap().reopened, [file]);
        // Phải giữ là dấu trong bảng: đặt, bỏ được. Chứng cứ cần nơi lưu nên nói rõ là không làm được, kể cả bỏ giữ.
        assert_eq!(files.keep(&tenant, actor, &record, Which::All).await.unwrap().kept, [file]);
        files.unkeep(&tenant, actor, &record, Which::All).await.unwrap();
        let held = files.hold_evidence(&tenant, actor, &record, Which::All, &record, None).await;
        let released = files.release_evidence(&tenant, actor, &record, Which::All).await;
        for error in [held.unwrap_err(), released.unwrap_err()] {
            assert_eq!(error.code(), "files.evidence_unavailable");
        }
        let result = files.withdraw(&tenant, actor, &record, Which::All).await.unwrap();
        assert_eq!(result.stopped, [file]);
        for (sql, count) in [
            ("SELECT COUNT(*) FROM files_file WHERE published_at IS NULL", 1),
            ("SELECT COUNT(*) FROM files_attachments", 0),
            ("SELECT COUNT(*) FROM files_events", 0),
        ] {
            assert_eq!(all.read().sql(sql).all::<(i64,)>().await.unwrap(), [(count,)], "{sql}");
        }
    })
    .await
    .unwrap();
}
