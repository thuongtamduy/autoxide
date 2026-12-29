//! Test của link chia sẻ (cả hai database): tạo cần `files.share` và quyền xem file; người không đăng nhập tải bằng
//! link; chỉ lưu băm token; hạn / số lượt / thu hồi; file vào thùng rác thì link chết; token sai / khách khác; nhiều
//! request cùng lúc không vượt số lượt; mọi việc ghi event.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::ShareLinkRow;
use crate::testing::upload_http;

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    app_in(test, &dir).await
}

/// Như [`app`], với nơi lưu file ở `dir` (test cần chạm vào nội dung đã lưu).
async fn app_in(test: &TestDatabase, dir: &std::path::Path) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS", "7")
        .tenant("a")
        .tenant_dedicated("b")
        .user_in("a", "ada", 0xada, &["files.upload", "files.share"])
        .user_in("a", "eve", 0xe7e, &["files.upload", "files.share"])
        .user_in("a", "plain", 0x91a, &["files.upload"])
        .user_in("a", "boss", 0xb055, &["files.manage", "files.share"])
        .user_in("b", "bob", 0xb0b, &["files.upload", "files.manage", "files.share"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn uploaded(app: &TestApp, token: &str, content: &[u8]) -> String {
    let (status, body) = upload_http(app, token, "báo cáo.txt", "text/plain", content).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().to_owned()
}

fn in_hours(hours: i64) -> String {
    (Timestamp::now() + Duration::from_hours(hours)).to_rfc3339()
}

async fn share(app: &TestApp, token: &str, id: &str, body: Value) -> TestResponse {
    app.post(&format!("/api/v1/files/{id}/share-links"))
        .token(token)
        .json(body)
        .send()
        .await
        .unwrap()
}

/// Tạo link (hạn 1 giờ, `max` lượt); trả (ID link, URL).
async fn created(app: &TestApp, id: &str, max: Option<u64>) -> (String, String) {
    let answer =
        share(app, "ada", id, json!({"expires_at": in_hours(1), "max_downloads": max})).await;
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    let data = answer.json()["data"].clone();
    (data["id"].as_str().unwrap().to_owned(), data["url"].as_str().unwrap().to_owned())
}

fn code(answer: &TestResponse) -> (StatusCode, Option<String>) {
    (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
}

async fn event_names(app: &TestApp) -> Vec<String> {
    let tenant = app.tenant("a").await.unwrap();
    let sql = "SELECT name FROM files_events ORDER BY id";
    let database = tenant.database();
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(String,)>().await;
    rows.unwrap().into_iter().map(|(name,)| name).collect()
}

#[tokio::test]
async fn tao_tai_va_liet_ke_link() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"shared content").await;

        // Thiếu `files.share`; file của người khác (không `files.manage`): không tạo được.
        let body = json!({"expires_at": in_hours(1)});
        assert_eq!(
            share(&app, "plain", &id, body.clone()).await.status_code(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            share(&app, "eve", &id, body.clone()).await.status_code(),
            StatusCode::NOT_FOUND
        );
        // Hạn đã qua / quá trần, số lượt sai: báo một lần.
        let bad = json!({"expires_at": in_hours(-1), "max_downloads": 0});
        let answer = share(&app, "ada", &id, bad).await;
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<&str> = answer.json()["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap())
            .collect::<Vec<_>>()
            .into_iter()
            .map(|field| if field == "expires_at" { "expires_at" } else { "max_downloads" })
            .collect();
        assert_eq!(fields, ["expires_at", "max_downloads"]);
        let far = share(&app, "ada", &id, json!({"expires_at": in_hours(8 * 24)})).await;
        assert_eq!(far.json()["errors"][0]["code"], "too_far", "{}", far.text());

        let answer = share(&app, "ada", &id, body.clone()).await;
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        assert_eq!(answer.header("location"), format!("/api/v1/files/{id}/share-links"));
        let url = answer.json()["data"]["url"].as_str().unwrap().to_owned();
        assert!(url.starts_with("/api/v1/files/shared/t"), "{url}");
        // Người quản lý chia sẻ được file của người khác.
        assert_eq!(share(&app, "boss", &id, body).await.status_code(), StatusCode::CREATED);

        // Không đăng nhập: tải được, header an toàn.
        let download = app.get(&url).send().await.unwrap();
        assert_eq!(download.status_code(), StatusCode::OK);
        assert_eq!(download.body(), b"shared content");
        assert_eq!(download.header("x-content-type-options"), "nosniff");
        assert!(download.header("content-disposition").starts_with("attachment"));
        assert_eq!(download.header("cache-control"), "private, no-store");
        // Không giới hạn lượt: nhận `Range`.
        let part = app.get(&url).header("range", "bytes=0-5").send().await.unwrap();
        assert_eq!(
            (part.status_code(), part.body()),
            (StatusCode::PARTIAL_CONTENT, &b"shared"[..])
        );

        // Danh sách: hai link, không có URL, đếm lượt.
        let list = app
            .get(&format!("/api/v1/files/{id}/share-links?order=asc"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(list.status_code(), StatusCode::OK, "{}", list.text());
        let links = list.json()["data"].clone();
        assert_eq!(links.as_array().unwrap().len(), 2);
        assert_eq!(
            (links[0]["downloads"].as_u64(), links[0]["status"].as_str()),
            (Some(2), Some("active"))
        );
        assert!(links[0]["url"].is_null());
        // Người không xem được file thì không xem được link.
        let other =
            app.get(&format!("/api/v1/files/{id}/share-links")).token("eve").send().await.unwrap();
        assert_eq!(other.status_code(), StatusCode::NOT_FOUND);

        // Database chỉ giữ băm của token, không giữ token thô.
        let tenant = app.tenant("a").await.unwrap();
        let rows = tenant.db().read().find::<ShareLinkRow>().all().await.unwrap();
        let raw = url.rsplit_once('.').unwrap().1;
        assert!(rows.iter().all(|row| row.token_hash != raw && !url.contains(&row.token_hash)));
        assert_eq!(rows[0].token_hash, autoxide_kernel::secret::sha256(raw));

        let names = event_names(&app).await;
        let count = |name: &str| names.iter().filter(|seen| *seen == name).count();
        assert_eq!(count("files.share_link_created"), 2);
        assert_eq!(count("files.share_link_downloaded"), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_luot_thu_hoi_het_han_va_thung_rac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"0123456789").await;
        let gone = |code: &str| (StatusCode::GONE, Some(code.to_owned()));

        // Hai lượt: `Range` bị bỏ qua (mỗi request một lượt cả file); lượt thứ ba bị từ chối.
        let (_, url) = created(&app, &id, Some(2)).await;
        let first = app.get(&url).header("range", "bytes=0-1").send().await.unwrap();
        assert_eq!((first.status_code(), first.body()), (StatusCode::OK, &b"0123456789"[..]));
        // 304 không tính lượt.
        let etag = first.header("etag").to_owned();
        let cached = app.get(&url).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(cached.status_code(), StatusCode::NOT_MODIFIED);
        assert_eq!(app.get(&url).send().await.unwrap().status_code(), StatusCode::OK);
        assert_eq!(code(&app.get(&url).send().await.unwrap()), gone("files.share_link_used_up"));

        // Thu hồi: chết ngay; thu hồi lại vẫn 204; người không xem được file thì 404.
        let (link, url) = created(&app, &id, None).await;
        let path = format!("/api/v1/files/{id}/share-links/{link}");
        assert_eq!(
            app.delete(&path).token("eve").send().await.unwrap().status_code(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.delete(&path).token("ada").send().await.unwrap().status_code(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.delete(&path).token("ada").send().await.unwrap().status_code(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(code(&app.get(&url).send().await.unwrap()), gone("files.share_link_revoked"));
        let wrong = format!("/api/v1/files/{id}/share-links/{}", Uuid::now_v7());
        let answer = app.delete(&wrong).token("ada").send().await.unwrap();
        assert_eq!(
            code(&answer),
            (StatusCode::NOT_FOUND, Some("files.share_link_not_found".to_owned()))
        );

        // Hết hạn.
        let (link, url) = created(&app, &id, None).await;
        let tenant = app.tenant("a").await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<ShareLinkRow>()
            .set(ShareLinkRow::EXPIRES_AT, Timestamp::now() - Duration::from_hours(1))
            .filter(ShareLinkRow::ID.eq(Uuid::parse_str(&link).unwrap()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(code(&app.get(&url).send().await.unwrap()), gone("files.share_link_expired"));

        // File vào thùng rác: mọi link còn sống chết; khôi phục file không làm link sống lại.
        let (_, url) = created(&app, &id, None).await;
        assert_eq!(app.get(&url).send().await.unwrap().status_code(), StatusCode::OK);
        let deleted = app.delete(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(code(&app.get(&url).send().await.unwrap()), gone("files.share_link_revoked"));
        let restored =
            app.post(&format!("/api/v1/files/{id}/restore")).token("ada").send().await.unwrap();
        assert_eq!(restored.status_code(), StatusCode::OK, "{}", restored.text());
        assert_eq!(code(&app.get(&url).send().await.unwrap()), gone("files.share_link_revoked"));

        // Xoá vĩnh viễn: dòng link đi theo file.
        app.delete(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap();
        let purged =
            app.delete(&format!("/api/v1/files/trash/{id}")).token("ada").send().await.unwrap();
        assert_eq!(purged.status_code(), StatusCode::NO_CONTENT, "{}", purged.text());
        let left = tenant.db().read_latest().find::<ShareLinkRow>().all().await.unwrap();
        assert!(left.is_empty(), "{left:?}");
        let names = event_names(&app).await;
        assert!(names.iter().any(|name| name == "files.share_link_revoked"));
    })
    .await
    .unwrap();
}

/// Token sai, thiếu tiền tố khách, hay ghép tiền tố khách khác: 404, không lộ gì.
#[tokio::test]
async fn token_sai_va_khach_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"of tenant a").await;
        let (_, url) = created(&app, &id, None).await;
        let not_found = (StatusCode::NOT_FOUND, Some("files.share_link_not_found".to_owned()));
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let a_prefix = format!("t{}.", a.id().as_uuid().simple());
        let swapped = url.replace(&a_prefix, &format!("t{}.", b.id().as_uuid().simple()));
        assert_ne!(swapped, url);
        assert_eq!(code(&app.get(&swapped).send().await.unwrap()), not_found);
        let bare = url.replace(&a_prefix, "");
        assert_eq!(code(&app.get(&bare).send().await.unwrap()), not_found);
        let bad = format!("{}x", &url[..url.len() - 1]);
        assert_eq!(code(&app.get(&bad).send().await.unwrap()), not_found);
        let garbage = "/api/v1/files/shared/tnotauuid.abc";
        assert_eq!(code(&app.get(garbage).send().await.unwrap()), not_found);
        // Link của khách `b` cho file của `b` dùng được; người của `b` không thấy file của `a`.
        let theirs = uploaded(&app, "bob", b"of tenant b").await;
        let answer = share(&app, "bob", &theirs, json!({"expires_at": in_hours(1)})).await;
        let url_b = answer.json()["data"]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&url_b).send().await.unwrap().body(), b"of tenant b");
        let cross = share(&app, "bob", &id, json!({"expires_at": in_hours(1)})).await;
        assert_eq!(cross.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Nhiều request cùng lúc trên link 3 lượt: đúng 3 lượt được phục vụ.
#[tokio::test]
async fn tai_dong_thoi_khong_vuot_so_luot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"race").await;
        let (link, url) = created(&app, &id, Some(3)).await;
        let requests = (0..8).map(|_| async { app.get(&url).send().await.unwrap().status_code() });
        let statuses = futures_util::future::join_all(requests).await;
        let served = statuses.iter().filter(|status| **status == StatusCode::OK).count();
        assert_eq!(served, 3, "{statuses:?}");
        assert!(statuses.iter().all(|status| [StatusCode::OK, StatusCode::GONE].contains(status)));
        let tenant = app.tenant("a").await.unwrap();
        let row = tenant
            .db()
            .read_latest()
            .find::<ShareLinkRow>()
            .filter(ShareLinkRow::ID.eq(Uuid::parse_str(&link).unwrap()))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.downloads, 3);
    })
    .await
    .unwrap();
}

/// Tool MCP gọi cùng service: tạo, liệt kê, thu hồi.
#[tokio::test]
async fn link_chia_se_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"via mcp").await;
        let mcp = app.mcp("ada").await.unwrap();
        let call = async |client: &autoxide_testkit::mcp::McpClient,
                          name: &str,
                          arguments: Value| {
            let result = client.call_tool(autoxide_testkit::tool(name, arguments)).await.unwrap();
            (result.is_error, result.structured_content.unwrap_or_default())
        };
        let arguments = json!({"id": id, "expires_at": in_hours(2), "max_downloads": 1});
        let (_, created) = call(&mcp, "files.create_share_link", arguments).await;
        let link = created["data"]["id"].as_str().unwrap().to_owned();
        let url = created["data"]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&url).send().await.unwrap().body(), b"via mcp");
        let (_, listed) = call(&mcp, "files.list_share_links", json!({"id": id})).await;
        assert_eq!(listed["data"][0]["status"], "used_up", "{listed}");
        let revoke = json!({"id": id, "link_id": link});
        call(&mcp, "files.revoke_share_link", revoke).await;
        let (_, listed) = call(&mcp, "files.list_share_links", json!({"id": id})).await;
        assert_eq!(listed["data"][0]["status"], "revoked", "{listed}");
        let (_, url_answer) = call(&mcp, "files.get_download_url", json!({"id": id})).await;
        let link_url = url_answer["data"]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&link_url).send().await.unwrap().body(), b"via mcp");
        // Không có `files.share`: tool từ chối.
        let plain = app.mcp("plain").await.unwrap();
        let refused = plain
            .call_tool(autoxide_testkit::tool(
                "files.create_share_link",
                json!({"id": id, "expires_at": in_hours(2)}),
            ))
            .await;
        assert!(refused.is_err() || refused.unwrap().is_error == Some(true));
    })
    .await
    .unwrap();
}

/// Câu trả lời tạo link mang token thô: `no-store` (lớp idempotency không lưu nó, cache không giữ). `HEAD` vào link không tính lượt, không ghi event; link giới hạn lượt không mời tải từng đoạn.
#[tokio::test]
async fn token_khong_luu_lai_va_head_khong_tinh_luot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"once").await;
        let path = format!("/api/v1/files/{id}/share-links");
        let body = json!({"expires_at": in_hours(1), "max_downloads": 1});
        let send = || {
            app.post(&path)
                .token("ada")
                .header("idempotency-key", "share-once")
                .json(body.clone())
                .send()
        };
        let first = send().await.unwrap();
        assert_eq!(first.status_code(), StatusCode::CREATED, "{}", first.text());
        assert_eq!(first.header("cache-control"), "no-store");
        let url = first.json()["data"]["url"].as_str().unwrap().to_owned();
        // `no-store` là điều lớp idempotency (module `idempotency`, không có trong app test này) đọc để không lưu thân
        // câu trả lời; kernel kiểm hành vi đó.

        let head = app.request(autoxide_testkit::http::Method::HEAD, &url).send().await.unwrap();
        assert_eq!(head.status_code(), StatusCode::OK);
        assert_eq!(head.header("content-length"), "4");
        assert!(head.body().is_empty());
        let names = event_names(&app).await;
        assert!(!names.iter().any(|name| name == "files.share_link_downloaded"));
        let get = app.get(&url).send().await.unwrap();
        assert_eq!((get.status_code(), get.body()), (StatusCode::OK, &b"once"[..]));
        assert!(!get.has_header("accept-ranges"));
        assert_eq!(code(&app.get(&url).send().await.unwrap()).0, StatusCode::GONE);

        let link =
            app.get(&format!("/api/v1/files/{id}/download-url")).token("ada").send().await.unwrap();
        assert_eq!(link.header("cache-control"), "no-store");
    })
    .await
    .unwrap();
}

/// Xoá mọi file thường dưới `dir` (nội dung đã lưu); dòng database còn nguyên.
fn wipe_stored_content(dir: &std::path::Path) -> usize {
    let mut removed = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            removed += wipe_stored_content(&path);
        } else {
            std::fs::remove_file(path).unwrap();
            removed += 1;
        }
    }
    removed
}

/// Mở nội dung lỗi (nội dung đã lưu mất) thì không mất lượt của link giới hạn lượt: lượt chỉ tính khi mở thành công.
#[tokio::test]
async fn mo_file_loi_khong_mat_luot_cua_link() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = app_in(test, &dir).await;
        let id = uploaded(&app, "ada", b"lost").await;
        let (link, url) = created(&app, &id, Some(1)).await;
        assert!(wipe_stored_content(&dir) > 0, "expected stored content under {dir:?}");
        let failed = app.get(&url).send().await.unwrap();
        assert_eq!(failed.status_code(), StatusCode::INTERNAL_SERVER_ERROR, "{}", failed.text());
        let tenant = app.tenant("a").await.unwrap();
        let row = tenant
            .db()
            .read_latest()
            .find::<ShareLinkRow>()
            .filter(ShareLinkRow::ID.eq(Uuid::parse_str(&link).unwrap()))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.downloads, 0, "a failed open must not use a download");
        assert!(!event_names(&app).await.iter().any(|name| name == "files.share_link_downloaded"));
    })
    .await
    .unwrap();
}

/// Gói giả: khách chỉ đọc khi `locked` bật.
#[derive(Default)]
struct Plan {
    locked: std::sync::atomic::AtomicBool,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::Entitlements for Plan {
    async fn snapshot(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
    ) -> Result<
        std::sync::Arc<autoxide_kernel::unstable::entitlement::TenantEntitlements>,
        autoxide_kernel::error::Error,
    > {
        let mut plan = autoxide_kernel::unstable::entitlement::TenantEntitlements::default();
        if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
            plan.access = autoxide_kernel::unstable::entitlement::TenantAccess::ReadOnly;
        }
        Ok(std::sync::Arc::new(plan))
    }

    async fn reserve(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn confirm(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn release(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn record_usage(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }
}

/// Khách chỉ đọc theo gói: `GET` và `HEAD` vào link được đối xử như nhau — trước khi tải hay xem trước đều nhận cùng
/// câu trả lời (`tenant_read_only`), không lượt nào được tính; mở khoá thì cả hai chạy lại.
#[tokio::test]
async fn khach_chi_doc_get_va_head_nhu_nhau() {
    TestDatabase::run(async |test| {
        let plan = std::sync::Arc::new(Plan::default());
        let provider: std::sync::Arc<dyn autoxide_kernel::unstable::entitlement::Entitlements> =
            plan.clone();
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .user_in("a", "ada", 0xada, &["files.upload", "files.share"])
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(provider)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let id = uploaded(&app, "ada", b"locked").await;
        // Một lượt: lần tải bị chặn mà vẫn tính lượt thì lượt GET sau khi mở khoá đã hết.
        let (_, url) = created(&app, &id, Some(1)).await;

        plan.locked.store(true, std::sync::atomic::Ordering::SeqCst);
        let head = app.request(autoxide_testkit::http::Method::HEAD, &url).send().await.unwrap();
        let get = app.get(&url).send().await.unwrap();
        assert_eq!(head.status_code(), get.status_code(), "HEAD như GET");
        assert_eq!(code(&get), (StatusCode::FORBIDDEN, Some("tenant_read_only".to_owned())));
        // Token bịa nêu đúng khách đó: như mọi token sai, không lộ khách đang chỉ đọc.
        let made_up = format!("{}.made-up", url.split_once('.').unwrap().0);
        let answer = app.get(&made_up).send().await.unwrap();
        assert_eq!(
            code(&answer),
            (StatusCode::NOT_FOUND, Some("files.share_link_not_found".to_owned()))
        );

        plan.locked.store(false, std::sync::atomic::Ordering::SeqCst);
        let head = app.request(autoxide_testkit::http::Method::HEAD, &url).send().await.unwrap();
        assert_eq!(head.status_code(), StatusCode::OK);
        let get = app.get(&url).send().await.unwrap();
        assert_eq!((get.status_code(), get.body()), (StatusCode::OK, &b"locked"[..]));
        let again = app.get(&url).send().await.unwrap();
        assert_eq!(code(&again), (StatusCode::GONE, Some("files.share_link_used_up".to_owned())));
    })
    .await
    .unwrap();
}

/// Tool MCP `files.upload_file` đi qua cả app (xác thực, permission, giới hạn thân request) và tạo file đọc lại được bằng REST.
#[tokio::test]
async fn upload_file_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mcp = app.mcp("ada").await.unwrap();
        let arguments =
            json!({"name": "mcp.txt", "content_type": "text/plain", "content_base64": "aGVsbG8="});
        let result =
            mcp.call_tool(autoxide_testkit::tool("files.upload_file", arguments)).await.unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let body = result.structured_content.unwrap_or_default();
        assert_eq!(body["data"]["status"], "completed", "{body}");
        let id = body["data"]["file"]["id"].as_str().unwrap().to_owned();
        let content =
            app.get(&format!("/api/v1/files/{id}/content")).token("ada").send().await.unwrap();
        assert_eq!(content.body(), b"hello");
    })
    .await
    .unwrap();
}

/// Trần của `upload_file` đạt được qua HTTP thật: gần trần (512 KiB) được nhận dù base64 phình ra, trên trần bị từ chối
/// bằng `files.upload_too_large_for_tool` (không phải 413 của lớp giới hạn thân request).
#[tokio::test]
async fn upload_file_gan_tran_qua_mcp() {
    use base64::Engine as _;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mcp = app.mcp("ada").await.unwrap();
        let encode =
            |size: usize| base64::engine::general_purpose::STANDARD.encode(vec![b'x'; size]);
        let call = async |size: usize| {
            let arguments = json!({
                "name": "near.bin",
                "content_type": "application/octet-stream",
                "content_base64": encode(size),
            });
            mcp.call_tool(autoxide_testkit::tool("files.upload_file", arguments)).await
        };
        let ok = call(512 * 1024).await.unwrap();
        assert_ne!(ok.is_error, Some(true), "{ok:?}");
        let body = ok.structured_content.unwrap_or_default();
        assert_eq!(body["data"]["status"], "completed", "{body}");
        let over = call(512 * 1024 + 1).await;
        let text = format!("{over:?}");
        assert!(text.contains("files.upload_too_large_for_tool"), "{text}");
    })
    .await
    .unwrap();
}

/// "File của mình" là của cả người duyệt: người chỉ có `files.upload` không duyệt cho agent của người khác xoá hẳn file của họ;
/// chủ file, hay người có `files.manage`, duyệt thì xoá được.
#[tokio::test]
async fn xoa_han_file_theo_quyen_cua_nguoi_duyet() {
    use autoxide_kernel::access::{ActorKind, Principal};
    use autoxide_testkit::http::Method;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.tenant("a").await.unwrap();
        let person = |id: u128, permission: &str| {
            Principal::new(Uuid::from_u128(id), [permission.to_owned()]).in_tenant(tenant.id())
        };
        let robot = person(0xada, "files.upload")
            .via_api_key(Uuid::from_u128(77))
            .with_actor_kind(ActorKind::Agent);
        app.users().set("robot", robot);
        // Có `files.manage` bên cạnh `files.upload`: tự xoá được file của người khác, nên duyệt cho agent xoá cũng được.
        app.users().set(
            "keeper",
            Principal::new(
                Uuid::from_u128(0xbee),
                ["files.upload", "files.manage"].map(str::to_owned),
            )
            .in_tenant(tenant.id()),
        );
        for (who, done) in [("eve", false), ("ada", true), ("keeper", true)] {
            let id = uploaded(&app, "ada", b"mine").await;
            let path = format!("/api/v1/files/{id}");
            let gone = app.request(Method::DELETE, &path).token("ada").send().await.unwrap();
            assert!(gone.status_code().is_success(), "{}", gone.text());
            let purge = async |who: &str, approval: Option<&str>| {
                let path = format!("/api/v1/files/trash/{id}");
                let mut request = app.request(Method::DELETE, &path).token(who);
                if let Some(id) = approval {
                    request = request.header("Autoxide-Approval", id);
                }
                request.send().await.unwrap()
            };
            let asked = purge("robot", None).await;
            assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
            let approval = asked.json()["data"]["id"].as_str().unwrap().to_owned();
            if !done {
                assert_eq!(purge(who, None).await.status_code(), StatusCode::NOT_FOUND);
            }
            let approve = format!("/api/v1/kernel/approvals/{approval}/approve");
            let approved = app.post(&approve).token(who).send().await.unwrap();
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
            let ran = purge("robot", Some(&approval)).await;
            assert_eq!(ran.status_code().is_success(), done, "{who}: {}", ran.text());
            if !done {
                assert_eq!(ran.json()["code"], "kernel.approval_too_narrow", "{}", ran.text());
            }
        }
    })
    .await
    .unwrap();
}
