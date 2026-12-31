//! Test của file công khai (cả hai database): đánh dấu cần `files.share` + `files.share_permanent` và quyền xem file;
//! người không đăng nhập tải ở địa chỉ ổn định, header an toàn và cache công khai; thôi công khai / thùng rác / chưa quét
//! sạch / khách khác / token sai đều 404 cùng một mã; gọi lại an toàn, đánh dấu đồng thời chỉ một event; tool MCP; hàm
//! `Files::public_files`; tải đọc bản mới nhất.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Files, PublicFile};
use crate::entity::{FileRow, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING, SCAN_UNSCANNED};
use crate::range::RangeRequest;
use crate::testing::{no_limits, other_tenant, service, upload, upload_http};

/// Ảnh PNG thật `width`×`height` (dựng được ảnh thu nhỏ).
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::ImageBuffer::from_fn(width, height, |x, _| image::Rgb([x as u8, 1, 2]))
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// Ảnh đúng cấu trúc file PNG mà bộ giải mã không đọc được kích thước (thiếu `IHDR`).
fn no_header_png() -> Vec<u8> {
    let whole = png(4, 4);
    [&whole[..8], &whole[33..]].concat()
}

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("a")
        .tenant("b")
        .user_in("a", "ada", 0xada, &["files.upload", "files.share", "files.share_permanent"])
        .user_in("a", "eve", 0xe7e, &["files.upload", "files.share"])
        .user_in("a", "plain", 0x91a, &["files.upload"])
        .user_in(
            "b",
            "bob",
            0xb0b,
            &["files.upload", "files.manage", "files.share", "files.share_permanent"],
        )
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn uploaded(app: &TestApp, token: &str, name: &str, kind: &str, content: &[u8]) -> String {
    let (status, body) = upload_http(app, token, name, kind, content).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().to_owned()
}

async fn publish(app: &TestApp, token: &str, id: &str) -> TestResponse {
    app.put(&format!("/api/v1/files/{id}/public")).token(token).send().await.unwrap()
}

async fn unpublish(app: &TestApp, token: &str, id: &str) -> TestResponse {
    app.delete(&format!("/api/v1/files/{id}/public")).token(token).send().await.unwrap()
}

/// Đánh dấu công khai, trả địa chỉ.
async fn published(app: &TestApp, id: &str) -> String {
    let answer = publish(app, "ada", id).await;
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    let data = answer.json()["data"].clone();
    assert_eq!(data["public"], true);
    assert!(data["published_at"].is_string(), "{data}");
    data["url"].as_str().unwrap().to_owned()
}

fn code(answer: &TestResponse) -> (StatusCode, Option<String>) {
    (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
}

fn not_public() -> (StatusCode, Option<String>) {
    (StatusCode::NOT_FOUND, Some("files.public_file_not_found".to_owned()))
}

async fn event_count(app: &TestApp, name: &str) -> usize {
    let tenant = app.tenant("a").await.unwrap();
    let sql = "SELECT name FROM files_events ORDER BY id";
    let database = tenant.database();
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(String,)>().await;
    rows.unwrap().into_iter().filter(|(event,)| event == name).count()
}

async fn row(app: &TestApp, id: &str) -> FileRow {
    let tenant = app.tenant("a").await.unwrap();
    let id = Uuid::parse_str(id).unwrap();
    let read = tenant.db().read_latest();
    read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await.unwrap().unwrap()
}

#[tokio::test]
async fn danh_dau_tai_cong_khai_va_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let logo = png(40, 20);
        let image = uploaded(&app, "ada", "logo.png", "image/png", &logo).await;
        let page =
            uploaded(&app, "ada", "page.html", "text/html", b"<script>alert(1)</script>").await;
        let eves = uploaded(&app, "eve", "eve.txt", "text/plain", b"eve").await;

        // Thiếu `files.share_permanent` (hay cả `files.share`): 403. File của người khác: 404 như không có.
        assert_eq!(publish(&app, "eve", &eves).await.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(publish(&app, "plain", &image).await.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(publish(&app, "ada", &eves).await.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(unpublish(&app, "eve", &image).await.status_code(), StatusCode::NOT_FOUND);

        // Chưa công khai: địa chỉ suy ra từ ID vẫn 404.
        let tenant = app.tenant("a").await.unwrap();
        let prefix = format!("t{}.", tenant.id().as_uuid().simple());
        let guessed = format!("/api/v1/files/public/{prefix}{image}");
        let missing = app.get(&guessed).send().await.unwrap();
        assert_eq!(code(&missing), not_public());
        // 404 không được cache (CDN không tự đoán hạn giữ): công khai xong là hiện ngay.
        assert_eq!(missing.header("cache-control"), "no-store");

        let url = published(&app, &image).await;
        assert!(url.ends_with(&guessed), "{url}");
        // Gọi lại: cùng địa chỉ, không event mới.
        assert_eq!(published(&app, &image).await, url);
        assert_eq!(event_count(&app, "files.file_published").await, 1);
        let file = app.get(&format!("/api/v1/files/{image}")).token("ada").send().await.unwrap();
        assert!(file.json()["data"]["published_at"].is_string());

        // Không đăng nhập: nội dung, ảnh raster hiện thẳng, header an toàn, cache công khai kèm ETag.
        let got = app.get(&url).send().await.unwrap();
        assert_eq!(got.status_code(), StatusCode::OK, "{}", got.text());
        assert_eq!(got.body(), logo);
        assert_eq!(got.header("content-type"), "image/png");
        assert_eq!(got.header("x-content-type-options"), "nosniff");
        assert!(got.header("content-security-policy").contains("sandbox"));
        assert!(got.header("content-disposition").starts_with("inline"));
        // Không chặn lập chỉ mục: ảnh công khai để website hiển thị (SEO ảnh).
        assert_eq!(got.header("x-robots-tag"), "");
        assert!(
            got.header("cache-control").starts_with("public"),
            "{}",
            got.header("cache-control")
        );
        let etag = got.header("etag").to_owned();
        assert!(!etag.is_empty());
        let again = app.get(&url).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED);
        let head = app.request(autoxide_testkit::http::Method::HEAD, &url).send().await.unwrap();
        assert_eq!(head.status_code(), StatusCode::OK);
        assert!(head.body().is_empty());
        // `Range` bỏ qua: luôn cả file (không có 206 / 416 cache công khai), không mời tải từng đoạn.
        let part = app.get(&url).header("range", "bytes=0-3").send().await.unwrap();
        assert_eq!(part.status_code(), StatusCode::OK);
        assert_eq!(part.body(), logo);
        assert_eq!(part.header("accept-ranges"), "");
        let far = app.get(&url).header("range", "bytes=999999-").send().await.unwrap();
        assert_eq!(far.status_code(), StatusCode::OK);

        // HTML (và mọi loại không phải ảnh raster): `attachment`, không hiển thị dưới origin của API.
        let page_url = published(&app, &page).await;
        let html = app.get(&page_url).send().await.unwrap();
        assert_eq!(html.status_code(), StatusCode::OK);
        assert!(html.header("content-disposition").starts_with("attachment"));
        assert!(html.header("content-security-policy").contains("sandbox"));

        // Thôi công khai: 404 ngay, cùng mã như file không có; gọi lại an toàn; một event.
        assert_eq!(unpublish(&app, "ada", &image).await.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(code(&app.get(&url).send().await.unwrap()), not_public());
        assert_eq!(
            code(&app.get(&url).header("if-none-match", &etag).send().await.unwrap()),
            not_public()
        );
        assert_eq!(unpublish(&app, "ada", &image).await.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(event_count(&app, "files.file_unpublished").await, 1);
        let missing = format!("/api/v1/files/public/{prefix}{}", Uuid::now_v7());
        assert_eq!(code(&app.get(&missing).send().await.unwrap()), not_public());

        // Công khai lại: cùng địa chỉ.
        assert_eq!(published(&app, &image).await, url);
        assert_eq!(app.get(&url).send().await.unwrap().status_code(), StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_token_sai_khong_phuc_vu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", "a.txt", "text/plain", b"of tenant a").await;
        let url = published(&app, &id).await;
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let a_prefix = format!("t{}.", a.id().as_uuid().simple());
        let b_prefix = format!("t{}.", b.id().as_uuid().simple());
        // ID file của khách `a` dưới tiền tố khách `b`, hay không tiền tố (khách mặc định): không thấy.
        let swapped = url.replace(&a_prefix, &b_prefix);
        assert_ne!(swapped, url);
        assert_eq!(code(&app.get(&swapped).send().await.unwrap()), not_public());
        let bare = url.replace(&a_prefix, "");
        assert_eq!(code(&app.get(&bare).send().await.unwrap()), not_public());
        // Khách của request (header) là `b` mà token không tiền tố: tra ở `b`, không thấy.
        let in_b = app.get(&bare).header("autoxide-tenant", "b").send().await.unwrap();
        assert_eq!(code(&in_b), not_public());
        for garbage in ["tnotauuid.abc", "not-a-uuid", "t0.x.y"] {
            let answer = app.get(&format!("/api/v1/files/public/{garbage}")).send().await.unwrap();
            assert_eq!(code(&answer), not_public(), "{garbage}");
        }
        let bad_id = format!("/api/v1/files/public/{a_prefix}not-a-uuid");
        assert_eq!(code(&app.get(&bad_id).send().await.unwrap()), not_public());
        // Người của `b` (kể cả `files.manage`) không đánh dấu được file của `a`.
        assert_eq!(publish(&app, "bob", &id).await.status_code(), StatusCode::NOT_FOUND);
        // File công khai của `b` phục vụ ở địa chỉ của `b`.
        let theirs = uploaded(&app, "bob", "b.txt", "text/plain", b"of tenant b").await;
        let answer = publish(&app, "bob", &theirs).await;
        let url_b = answer.json()["data"]["url"].as_str().unwrap().to_owned();
        assert!(url_b.contains(&b_prefix), "{url_b}");
        assert_eq!(app.get(&url_b).send().await.unwrap().body(), b"of tenant b");
        // Còn file của `a` vẫn phục vụ ở địa chỉ của `a`.
        assert_eq!(app.get(&url).send().await.unwrap().body(), b"of tenant a");
        // Khách chỉ lấy từ URL: ID file của `b` không tiền tố, request nêu khách `b` (header) — vẫn là khách mặc định,
        // không thấy; địa chỉ của `b` thì không đổi theo header của khách khác.
        let bare_b = url_b.replace(&b_prefix, "");
        let headed = app.get(&bare_b).header("autoxide-tenant", "b").send().await.unwrap();
        assert_eq!(code(&headed), not_public());
        let other = app.get(&url_b).header("autoxide-tenant", "a").send().await.unwrap();
        assert_eq!(other.body(), b"of tenant b");
        // Mỗi file một địa chỉ: UUID viết khác dạng (liền, hoa), hay tiền tố của khách mặc định, đều 404.
        let file_id = Uuid::parse_str(&id).unwrap();
        let simple = url.replace(&id, &file_id.simple().to_string());
        assert_eq!(code(&app.get(&simple).send().await.unwrap()), not_public());
        let upper = url.replace(&id, &id.to_uppercase());
        assert_eq!(code(&app.get(&upper).send().await.unwrap()), not_public());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thung_rac_va_chua_quet_sach_khong_phuc_vu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", "a.txt", "text/plain", b"trash me").await;
        let url = published(&app, &id).await;

        // Đang chờ quét (vd quét lại): 404; đánh dấu thì báo đúng lý do (409).
        let tenant = app.tenant("a").await.unwrap();
        let file_id = Uuid::parse_str(&id).unwrap();
        let set_scan = async |status: &str| {
            let transaction = tenant.db().begin_write().await.unwrap();
            let update =
                transaction.update::<FileRow>().set(FileRow::SCAN_STATUS, status.to_owned());
            update.filter(FileRow::ID.eq(file_id)).exec().await.unwrap();
            transaction.commit().await.unwrap();
        };
        set_scan(SCAN_PENDING).await;
        assert_eq!(code(&app.get(&url).send().await.unwrap()), not_public());
        let refused = publish(&app, "ada", &id).await;
        assert_eq!(code(&refused), (StatusCode::CONFLICT, Some("files.scan_pending".to_owned())));
        set_scan(crate::entity::SCAN_CLEAN).await;
        assert_eq!(app.get(&url).send().await.unwrap().status_code(), StatusCode::OK);

        // Thùng rác: 404, dấu công khai bị xoá; khôi phục không công khai lại.
        let deleted = app.delete(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(code(&app.get(&url).send().await.unwrap()), not_public());
        assert!(row(&app, &id).await.published_at.is_none());
        let path = format!("/api/v1/files/{id}/restore");
        let restored = app.post(&path).token("ada").send().await.unwrap();
        assert_eq!(restored.status_code(), StatusCode::OK, "{}", restored.text());
        assert_eq!(restored.json()["data"]["published_at"], Value::Null);
        assert_eq!(code(&app.get(&url).send().await.unwrap()), not_public());
    })
    .await
    .unwrap();
}

/// Nhiều lệnh đánh dấu cùng lúc: mọi lệnh thành công, cùng địa chỉ, đúng một event. Đánh dấu chạy cùng lúc với đưa vào
/// thùng rác: không bao giờ còn file trong thùng rác mà vẫn công khai.
#[tokio::test]
async fn danh_dau_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", "a.txt", "text/plain", b"race").await;
        let requests = (0..6).map(|_| publish(&app, "ada", &id));
        let answers = futures_util::future::join_all(requests).await;
        let urls: Vec<String> = answers
            .iter()
            .map(|answer| {
                assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
                answer.json()["data"]["url"].as_str().unwrap().to_owned()
            })
            .collect();
        assert!(urls.windows(2).all(|pair| pair[0] == pair[1]), "{urls:?}");
        assert_eq!(event_count(&app, "files.file_published").await, 1);

        for round in 0..4 {
            let id =
                uploaded(&app, "ada", "b.txt", "text/plain", format!("r{round}").as_bytes()).await;
            let trash = async {
                app.delete(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap()
            };
            let (published, trashed) = tokio::join!(publish(&app, "ada", &id), trash);
            assert_eq!(trashed.status_code(), StatusCode::NO_CONTENT, "{}", trashed.text());
            assert!(
                [StatusCode::OK, StatusCode::NOT_FOUND].contains(&published.status_code()),
                "{}",
                published.text()
            );
            let row = row(&app, &id).await;
            assert!(row.deleted_at.is_some());
            assert!(row.published_at.is_none(), "round {round}: trashed file still public");
        }
    })
    .await
    .unwrap();
}

/// Tool MCP gọi cùng service và cùng permission.
#[tokio::test]
async fn cong_khai_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", "a.txt", "text/plain", b"via mcp").await;
        let call = async |token: &str, name: &str, arguments: Value| {
            let client = app.mcp(token).await.unwrap();
            let result = client.call_tool(autoxide_testkit::tool(name, arguments)).await;
            result.map(|result| (result.is_error, result.structured_content.unwrap_or_default()))
        };
        let (_, answer) = call("ada", "files.publish_file", json!({"id": id})).await.unwrap();
        assert_eq!(answer["data"]["public"], true, "{answer}");
        let url = answer["data"]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&url).send().await.unwrap().body(), b"via mcp");
        let (_, answer) = call("ada", "files.unpublish_file", json!({"id": id})).await.unwrap();
        assert_eq!(answer["data"]["public"], false, "{answer}");
        assert_eq!(answer["data"]["url"], Value::Null);
        assert_eq!(code(&app.get(&url).send().await.unwrap()), not_public());
        // Không có `files.share_permanent`: tool từ chối.
        let refused = call("eve", "files.publish_file", json!({"id": id})).await;
        assert!(refused.is_err() || refused.unwrap().0 == Some(true));
    })
    .await
    .unwrap();
}

fn sharer(id: Uuid) -> Principal {
    let permissions = ["files.upload", "files.share", "files.share_permanent"];
    Principal::new(id, permissions.map(str::to_owned))
}

/// Đặt thẳng trong database: file `id` (kể cả trong thùng rác) mang dấu công khai và kết quả quét `scan`.
async fn mark_public(tenant: &TenantContext, id: Uuid, scan: &str) {
    let transaction = tenant.db().begin_write().await.unwrap();
    let update = transaction
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::PUBLISHED_AT, Some(Timestamp::now()))
        .set(FileRow::SCAN_STATUS, scan.to_owned());
    assert_eq!(update.filter(FileRow::ID.eq(id)).exec().await.unwrap(), 1);
    transaction.commit().await.unwrap();
}

/// `Files::public_files`: lô trộn chỉ trả file đang được phục vụ công khai của đúng khách, không cần người gọi; ID khác
/// vắng mặt như nhau; ID trùng không sao; lô rỗng trả rỗng.
#[tokio::test]
async fn public_files_chi_tra_file_dang_cong_khai() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let other = other_tenant(&database);
        let ada = sharer(Uuid::now_v7());
        let new = async |tenant: &TenantContext, public: bool| {
            let file = upload(&files, tenant, &ada, "a.txt", "text/plain", b"x").await;
            if public {
                files.publish(tenant, &ada, file.id).await.unwrap();
            }
            file.id
        };
        let (first, second) = (new(&tenant, true).await, new(&tenant, true).await);
        let private = new(&tenant, false).await;
        let stopped = new(&tenant, true).await;
        files.unpublish(&tenant, &ada, stopped).await.unwrap();
        let trashed = new(&tenant, true).await;
        files.delete(&tenant, &ada, trashed).await.unwrap();
        // Trong thùng rác mà còn dấu công khai (dữ liệu lệch): vẫn không trả.
        let marked = new(&tenant, true).await;
        files.delete(&tenant, &ada, marked).await.unwrap();
        mark_public(&tenant, marked, SCAN_UNSCANNED).await;
        // Còn dấu công khai nhưng chưa quét sạch.
        let mut unscanned = Vec::new();
        for status in [SCAN_PENDING, SCAN_INFECTED, SCAN_FAILED] {
            let id = new(&tenant, true).await;
            mark_public(&tenant, id, status).await;
            unscanned.push(id);
        }
        let foreign = new(&other, true).await;

        let mut batch = vec![first, private, stopped, trashed, marked, foreign, Uuid::now_v7()];
        batch.extend(unscanned);
        batch.extend([second, first]);
        let urls = Files::public_files(&*files, &tenant, &batch).await.unwrap();
        assert_eq!(urls.len(), 2, "{urls:?}");
        for id in [first, second] {
            // Khách mặc định: chỉ ID file, không tiền tố.
            assert!(urls[&id].url.ends_with(&format!("/api/v1/files/public/{id}")), "{urls:?}");
            // Không phải ảnh: chỉ có địa chỉ.
            assert_eq!(urls[&id], PublicFile::new(urls[&id].url.clone()));
        }
        // Khách kia chỉ thấy file của mình, địa chỉ mang tiền tố của nó.
        let urls = Files::public_files(&*files, &other, &batch).await.unwrap();
        let token = format!("t{}.{foreign}", other.id().as_uuid().simple());
        assert_eq!(urls.len(), 1, "{urls:?}");
        assert!(urls[&foreign].url.ends_with(&format!("/api/v1/files/public/{token}")), "{urls:?}");

        assert!(Files::public_files(&*files, &tenant, &[]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// `Files::public_files`: tối đa 200 ID khác nhau; số truy vấn không đổi theo cỡ lô; lô rỗng hay quá giới hạn không chạm
/// database.
#[tokio::test]
async fn public_files_gioi_han_va_so_truy_van() {
    TestDatabase::run(async |test| {
        // Qua app: `Files` do module công bố, trên database mà bộ đếm câu lệnh của test thấy.
        let app = app(test).await;
        let files = app.api::<dyn Files>().unwrap();
        let tenant = app.tenant("a").await.unwrap();
        let mut ids = Vec::new();
        let mut given = std::collections::HashMap::new();
        for _ in 0..3 {
            let id = uploaded(&app, "ada", "a.txt", "text/plain", b"x").await;
            let url = published(&app, &id).await;
            ids.push(Uuid::parse_str(&id).unwrap());
            given.insert(ids[ids.len() - 1], url);
        }
        let (one, single) = test.statements(files.public_files(&tenant, &ids[..1])).await;
        assert_eq!(one.unwrap().len(), 1);
        ids.resize_with(200, Uuid::now_v7);
        // ID trùng không tính vào giới hạn.
        ids.push(ids[0]);
        let (many, full) = test.statements(files.public_files(&tenant, &ids)).await;
        // Đúng địa chỉ mà lệnh đánh dấu công khai đã trả.
        let many = many.unwrap().into_iter().map(|(id, file)| (id, file.url));
        assert_eq!(many.collect::<std::collections::HashMap<_, _>>(), given);
        assert_eq!(full.len(), single.len(), "{single:#?} {full:#?}");
        let queries = full.iter().filter(|sql| sql.contains("files_file")).count();
        assert_eq!(queries, 1, "{full:#?}");
        let queries = full.iter().filter(|sql| sql.contains("files_variants")).count();
        assert_eq!(queries, 1, "{full:#?}");

        ids.push(Uuid::now_v7());
        let (refused, none) = test.statements(files.public_files(&tenant, &ids)).await;
        let refused = refused.unwrap_err();
        assert_eq!(refused.code(), "validation_failed");
        let field = &refused.fields()[0];
        assert_eq!((field.field.as_str(), field.code.as_str()), ("ids", "too_many"));
        assert!(none.is_empty(), "{none:#?}");
        let (empty, none) = test.statements(files.public_files(&tenant, &[])).await;
        assert!(empty.unwrap().is_empty() && none.is_empty(), "{none:#?}");
    })
    .await
    .unwrap();
}

/// Tải ở địa chỉ công khai đọc bản mới nhất: thôi công khai sau khi bản sao đọc đã đóng băng vẫn có hiệu lực ngay.
#[tokio::test]
async fn tai_cong_khai_doc_ban_moi_nhat() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = sharer(Uuid::now_v7());
        let file = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"x").await;
        files.publish(&tenant, &ada, file.id).await.unwrap();
        test.freeze_reads(&database).await.unwrap();
        files.unpublish(&tenant, &ada, file.id).await.unwrap();
        let whole = RangeRequest::default();
        let refused = files.download_public_id(&tenant, file.id, None, &whole, |_| false).await;
        assert_eq!(
            refused.err().map(|error| error.code().to_owned()).as_deref(),
            Some("files.public_file_not_found")
        );
    })
    .await
    .unwrap();
}

/// Ảnh thu nhỏ ở địa chỉ công khai (`?variant=`): hiện thẳng; file thôi công khai thì 404 như file, trước cả việc xét cỡ.
#[tokio::test]
async fn anh_thu_nho_cong_khai() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = sharer(Uuid::now_v7());
        let image = upload(&files, &tenant, &ada, "a.png", "image/png", &png(600, 400)).await;
        files.make_variants(&tenant, image.id).await.unwrap();
        files.publish(&tenant, &ada, image.id).await.unwrap();
        let whole = RangeRequest::default();
        let download = files
            .download_public_id(&tenant, image.id, Some(256), &whole, |_| false)
            .await
            .unwrap();
        let served = download.unwrap().served;
        assert!(served.content_type.starts_with("image/"), "{}", served.content_type);
        let missing =
            files.download_public_id(&tenant, image.id, Some(17), &whole, |_| false).await;
        assert_eq!(
            missing.err().map(|error| error.code().to_owned()).as_deref(),
            Some("files.variant_not_found")
        );
        files.unpublish(&tenant, &ada, image.id).await.unwrap();
        for size in [Some(256), Some(17)] {
            let refused =
                files.download_public_id(&tenant, image.id, size, &whole, |_| false).await;
            assert_eq!(
                refused.err().map(|error| error.code().to_owned()).as_deref(),
                Some("files.public_file_not_found")
            );
        }
    })
    .await
    .unwrap();
}

/// Xoá tài khoản người tải lên: file bị xoá thôi công khai; file được giữ vì gắn vào bản ghi của module khác vẫn công
/// khai (thuộc chủ bản ghi).
#[tokio::test]
async fn xoa_tai_khoan_nguoi_tai_len() {
    use autoxide_kernel::event::{Delivered, EventHandler as _};

    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = sharer(Uuid::now_v7());
        let own = upload(&files, &tenant, &ada, "me.txt", "text/plain", b"me").await;
        let product = upload(&files, &tenant, &ada, "p.txt", "text/plain", b"product").await;
        files.publish(&tenant, &ada, own.id).await.unwrap();
        files.publish(&tenant, &ada, product.id).await.unwrap();
        let record = crate::api::RecordKey::new("catalog.product", Uuid::now_v7()).unwrap();
        crate::api::Attachments::attach(&*files, &tenant, &ada, &record, product.id).await.unwrap();
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        files.handle(&deleted).await.unwrap();
        let whole = RangeRequest::default();
        let gone = files.download_public_id(&tenant, own.id, None, &whole, |_| false).await;
        assert_eq!(
            gone.err().map(|error| error.code().to_owned()).as_deref(),
            Some("files.public_file_not_found")
        );
        let kept = files.download_public_id(&tenant, product.id, None, &whole, |_| false).await;
        assert!(kept.unwrap().is_some());
    })
    .await
    .unwrap();
}

/// `Files::public_files` nêu chữ thay ảnh đúng như người ta gõ (chữ thường, không phải HTML), chỉ của file đang công khai ở đúng
/// khách; không tốn thêm câu truy vấn nào.
#[tokio::test]
async fn public_files_co_chu_thay_anh() {
    const TEXT: &str = "Ấm trà \"xanh\" <b>&amp; chén";

    TestDatabase::run(async |test| {
        let app = app(test).await;
        let files = app.api::<dyn Files>().unwrap();
        let tenant = app.tenant("a").await.unwrap();
        let mut ids = Vec::new();
        for name in ["tea.png", "bare.png", "private.png"] {
            let id = uploaded(&app, "ada", name, "image/png", &png(40, 20)).await;
            ids.push(Uuid::parse_str(&id).unwrap());
        }
        for id in &ids[..2] {
            published(&app, &id.to_string()).await;
        }
        let (_, plain) = test.statements(files.public_files(&tenant, &ids)).await;
        let write = async |id: Uuid, text: Value| {
            let request = app.patch(&format!("/api/v1/files/{id}")).token("ada");
            let answer = request.json(json!({"alt_text": text})).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        write(ids[0], json!(TEXT)).await;
        write(ids[2], json!("not for everyone")).await;
        let (told, full) = test.statements(files.public_files(&tenant, &ids)).await;
        assert_eq!(full.len(), plain.len(), "{plain:#?} {full:#?}");
        let told = told.unwrap();
        assert_eq!(told.len(), 2, "{told:?}");
        let url = told[&ids[0]].url.clone();
        assert_eq!(told[&ids[0]], PublicFile::new(url).with_dimensions(40, 20).with_alt_text(TEXT));
        assert_eq!(told[&ids[1]].alt_text, None);
        let other = app.tenant("b").await.unwrap();
        assert!(files.public_files(&other, &ids).await.unwrap().is_empty());
        write(ids[0], Value::Null).await;
        assert_eq!(files.public_files(&tenant, &ids).await.unwrap()[&ids[0]].alt_text, None);
    })
    .await
    .unwrap();
}

/// `(địa chỉ, rộng, cao)` của từng ảnh thu nhỏ, đúng thứ tự trả về.
fn shapes(file: &PublicFile) -> Vec<(&str, u32, u32)> {
    file.thumbnails.iter().map(|one| (one.url.as_str(), one.width, one.height)).collect()
}

/// `Files::public_files` của ảnh, từ lúc tải lên qua job tới địa chỉ: rộng / cao ảnh gốc theo hướng EXIF, các cỡ đang có
/// xếp theo chiều rộng, địa chỉ nào cũng tải được không cần đăng nhập và đúng kích thước đã nêu; ảnh nhỏ, ảnh động chỉ có
/// kích thước; số câu không theo số ảnh; ẩn hay thôi công khai thì mọi địa chỉ cùng đóng.
#[tokio::test]
async fn public_files_kich_thuoc_va_cac_co_cua_anh() {
    use crate::variants::render::tests::{animated_gif, turned_jpeg};

    TestDatabase::run(async |test| {
        let app = app(test).await;
        let files = app.api::<dyn Files>().unwrap();
        let tenant = app.tenant("a").await.unwrap();
        let mut ids = Vec::new();
        for (name, kind, content) in [
            ("wide.png", "image/png", png(1500, 900)),
            ("turned.jpg", "image/jpeg", turned_jpeg(600, 300, 6)),
            ("tiny.png", "image/png", png(40, 20)),
            ("moving.gif", "image/gif", animated_gif(400, 300)),
            ("broken.png", "image/png", no_header_png()),
        ] {
            let id = uploaded(&app, "ada", name, kind, &content).await;
            published(&app, &id).await;
            ids.push(Uuid::parse_str(&id).unwrap());
        }
        // Job chưa chạy: có địa chỉ, kích thước chưa biết.
        let early = files.public_files(&tenant, &ids).await.unwrap();
        assert_eq!(early.len(), 5);
        // Kích thước đọc ngay lúc tải lên; ảnh thu nhỏ do job dựng sau.
        assert_eq!((early[&ids[0]].width, early[&ids[0]].height), (Some(1500), Some(900)));
        assert!(early.values().all(|file| file.thumbnails.is_empty()));
        let versions = |rows: Vec<FileRow>| rows.into_iter().map(|row| row.updated_at);
        let mut before = Vec::new();
        for id in &ids {
            before.push(row(&app, &id.to_string()).await);
        }
        while app.run_jobs().await.unwrap() > 0 {}
        let mut after = Vec::new();
        for id in &ids {
            after.push(row(&app, &id.to_string()).await);
        }
        // Dựng ảnh thu nhỏ không đổi phiên bản (`ETag` / `If-Match`) của file.
        assert!(versions(before).eq(versions(after)));

        let (one, single) = test.statements(files.public_files(&tenant, &ids[..1])).await;
        let (all, full) = test.statements(files.public_files(&tenant, &ids)).await;
        assert_eq!(full.len(), single.len(), "{single:#?} {full:#?}");
        let all = all.unwrap();
        assert_eq!(one.unwrap()[&ids[0]], all[&ids[0]]);
        let dimensions: Vec<_> = ids.iter().map(|id| (all[id].width, all[id].height)).collect();
        assert_eq!(
            dimensions,
            [
                (Some(1500), Some(900)),
                (Some(300), Some(600)),
                (Some(40), Some(20)),
                (Some(400), Some(300)),
                (None, None),
            ]
        );
        let wide = &all[&ids[0]];
        let url = |size: u32| format!("{}?variant={size}", wide.url);
        let (small, large) = (url(256), url(1024));
        assert_eq!(shapes(wide), [(small.as_str(), 256, 154), (large.as_str(), 1024, 614)]);
        let turned = &all[&ids[1]];
        assert_eq!(shapes(turned), [(format!("{}?variant=256", turned.url).as_str(), 128, 256)]);
        assert!(ids[2..].iter().all(|id| all[id].thumbnails.is_empty()));

        // Không đăng nhập: mỗi địa chỉ trả đúng ảnh đã nêu.
        for (address, width, height) in [shapes(wide), shapes(turned)].concat() {
            let got = app.get(address).send().await.unwrap();
            assert_eq!(got.status_code(), StatusCode::OK, "{address}");
            let image = image::load_from_memory(got.body()).unwrap();
            assert_eq!((image.width(), image.height()), (width, height), "{address}");
        }

        // Khách khác không thấy gì.
        let other = app.tenant("b").await.unwrap();
        assert!(files.public_files(&other, &ids).await.unwrap().is_empty());

        // Thôi công khai một ảnh, giữ lại một ảnh: vắng mặt, ảnh gốc và mọi cỡ cùng đóng.
        let first = ids[0].to_string();
        assert_eq!(unpublish(&app, "ada", &first).await.status_code(), StatusCode::NO_CONTENT);
        let transaction = tenant.db().begin_write().await.unwrap();
        let update =
            transaction.update::<FileRow>().set(FileRow::WITHHELD_AT, Some(Timestamp::now()));
        assert_eq!(update.filter(FileRow::ID.eq(ids[1])).exec().await.unwrap(), 1);
        transaction.commit().await.unwrap();
        let left = files.public_files(&tenant, &ids).await.unwrap();
        assert!(left.len() == 3 && !left.contains_key(&ids[0]) && !left.contains_key(&ids[1]));
        for file in [wide, turned] {
            for address in shapes(file).iter().map(|one| one.0).chain([file.url.as_str()]) {
                assert_eq!(
                    code(&app.get(address).send().await.unwrap()),
                    not_public(),
                    "{address}"
                );
            }
        }
    })
    .await
    .unwrap();
}

/// Ảnh lưu từ trước khi máy chủ đọc kích thước lúc lưu (đủ ảnh thu nhỏ, chưa có rộng / cao): trả ảnh thu nhỏ, kích thước để
/// trống; job dọn mỗi giờ điền kích thước mà không dựng lại ảnh thu nhỏ.
#[tokio::test]
async fn ghi_kich_thuoc_anh_goc() {
    use crate::entity::VariantRow;

    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = sharer(Uuid::now_v7());
        let image = upload(&files, &tenant, &ada, "a.png", "image/png", &png(600, 400)).await;
        files.publish(&tenant, &ada, image.id).await.unwrap();
        files.make_variants(&tenant, image.id).await.unwrap();
        let made = async || tenant.db().read_latest().find::<VariantRow>().all().await.unwrap();
        let known = Files::public_files(&*files, &tenant, &[image.id]).await.unwrap();
        assert_eq!((known[&image.id].width, known[&image.id].height), (Some(600), Some(400)));
        let thumbnails = made().await;
        assert_eq!(thumbnails.len(), 1);

        let transaction = tenant.db().begin_write().await.unwrap();
        let old = transaction
            .update::<FileRow>()
            .set(FileRow::MEASURED, None::<bool>)
            .set(FileRow::WIDTH, None::<i64>)
            .set(FileRow::HEIGHT, None::<i64>);
        old.filter(FileRow::ID.eq(image.id)).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let unknown = Files::public_files(&*files, &tenant, &[image.id]).await.unwrap();
        assert_eq!((unknown[&image.id].width, unknown[&image.id].height), (None, None));
        assert_eq!(unknown[&image.id].thumbnails, known[&image.id].thumbnails);
        let tenants = crate::testing::tenants(&database);
        let every = autoxide_testkit::all_tenants(&database);
        let started = std::time::Instant::now();
        let swept = files.sweep_unmeasured(&tenants, &every, started, Timestamp::now());
        assert_eq!(swept.await.unwrap().done, 1);
        files.make_variants(&tenant, image.id).await.unwrap();
        assert_eq!(Files::public_files(&*files, &tenant, &[image.id]).await.unwrap(), known);
        assert_eq!(made().await, thumbnails);
    })
    .await
    .unwrap();
}
