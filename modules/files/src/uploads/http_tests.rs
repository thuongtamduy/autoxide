//! Test qua REST của lượt tải lên (cả hai database): client gửi nội dung tới đích được cấp mà không đăng nhập; nhiều
//! phần với job; cách ly khách (lượt và link của khách này không dùng được ở khách khác); loại thật.

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::testing::upload_http;

async fn app(test: &TestDatabase, part_bytes: &str) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_UPLOAD_PART_BYTES", part_bytes)
        .user("ada", 0xada, &["files.upload"])
        .user("bob", 0xb0b, &["files.upload"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("the job queue did not empty");
}

/// Một phần: 201 với `target` (link tương đối về chính API, không cần đăng nhập), PUT, hoàn tất 200 với file, tải
/// xuống đúng nội dung. Nhiều phần: 202, job ghép, theo dõi lượt tới `completed`.
#[tokio::test]
async fn tai_len_qua_rest_tren_o_dia() {
    TestDatabase::run(async |test| {
        let app = app(test, "4").await;
        let (status, body) = upload_http(&app, "ada", "a.txt", "text/plain", b"hey").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let file = &body["data"]["file"];
        assert_eq!(
            (file["size"].as_u64(), file["content_type"].as_str()),
            (Some(3), Some("text/plain"))
        );
        let id = file["id"].as_str().unwrap();
        let content =
            app.get(&format!("/api/v1/files/{id}/content")).token("ada").send().await.unwrap();
        assert_eq!(content.body(), b"hey");

        let start = json!({"name": "b.txt", "content_type": "text/plain", "size": 10});
        let answer =
            app.post("/api/v1/files/uploads").token("ada").json(start).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED);
        assert!(answer.header("location").starts_with("/api/v1/files/uploads/"));
        let upload = answer.json()["data"].clone();
        assert_eq!(
            (upload["part_count"].as_u64(), upload["target"].clone()),
            (Some(3), Value::Null)
        );
        let id = upload["id"].as_str().unwrap().to_owned();
        let parts = app
            .get(&format!("/api/v1/files/uploads/{id}/parts"))
            .token("ada")
            .send()
            .await
            .unwrap();
        let parts = parts.json()["data"].as_array().unwrap().clone();
        for (part, bytes) in parts.iter().zip([&b"0123"[..], b"4567", b"89"]) {
            let url = part["target"]["url"].as_str().unwrap();
            let sent = app.put(url).bytes(bytes.to_vec()).send().await.unwrap();
            assert_eq!(sent.status_code(), StatusCode::OK, "{}", sent.text());
        }
        // Thân sai cỡ qua HTTP: 422, không giữ.
        let url = parts[2]["target"]["url"].as_str().unwrap();
        let wrong = app.put(url).bytes(b"8".to_vec()).send().await.unwrap();
        assert_eq!(
            (wrong.status_code(), wrong.json()["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("files.part_mismatch"))
        );
        let path = format!("/api/v1/files/uploads/{id}/complete");
        let answer = app.post(&path).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        assert_eq!(answer.json()["data"]["status"], "completing");
        drain(&app).await;
        let answer =
            app.get(&format!("/api/v1/files/uploads/{id}")).token("ada").send().await.unwrap();
        assert_eq!(answer.json()["data"]["status"], "completed");
        let content =
            app.get(&format!("/api/v1/files/{id}/content")).token("ada").send().await.unwrap();
        assert_eq!(content.body(), b"0123456789");
        // Gọi lại sau khi xong: 200, cùng file.
        let again = app.post(&path).token("ada").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::OK);
        assert_eq!(again.json()["data"]["file"]["id"].as_str(), Some(id.as_str()));
        // Người khác: như không có.
        let theirs =
            app.get(&format!("/api/v1/files/uploads/{id}")).token("bob").send().await.unwrap();
        assert_eq!(theirs.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Link sai qua HTTP: 403 `files.upload_link_invalid`, kể cả không token, token rác; khai PNG mà gửi ELF: lượt hỏng
/// với `files.type_mismatch`.
#[tokio::test]
async fn link_sai_va_loai_gia_qua_rest() {
    TestDatabase::run(async |test| {
        let app = app(test, "1048576").await;
        let start = json!({"name": "a.txt", "content_type": "text/plain", "size": 3});
        let answer =
            app.post("/api/v1/files/uploads").token("ada").json(start).send().await.unwrap();
        let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        for url in [
            format!("/api/v1/files/uploads/{id}/parts/1?token=1-00"),
            format!("/api/v1/files/uploads/{id}/parts/1?token=t{}.1-00", Uuid::now_v7().simple()),
        ] {
            let sent = app.put(&url).bytes(b"abc".to_vec()).send().await.unwrap();
            assert_eq!(
                (sent.status_code(), sent.json()["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("files.upload_link_invalid")),
                "{url}"
            );
        }
        let missing = app
            .put(&format!("/api/v1/files/uploads/{id}/parts/1"))
            .bytes(b"abc".to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", missing.text());

        let elf = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x3e\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0rest";
        let (status, body) = upload_http(&app, "ada", "a.png", "image/png", elf).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("files.type_mismatch")),
            "{body}"
        );
    })
    .await
    .unwrap();
}

/// Cách ly khách: link mang khách của nó (mở từ đâu cũng đúng khách); người khách B không thấy lượt của khách A; đổi
/// tiền tố khách trong token sang B thì không mở được; nội dung nằm dưới tiền tố của khách A.
#[tokio::test]
async fn cach_ly_khach() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 0xada, &["files.upload", "files.manage"])
            .user_in("b", "bob", 0xb0b, &["files.upload", "files.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let start = json!({"name": "a.txt", "content_type": "text/plain", "size": 3});
        let answer =
            app.post("/api/v1/files/uploads").token("ada").json(start).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let upload = answer.json()["data"].clone();
        let id = upload["id"].as_str().unwrap().to_owned();
        let url = upload["target"]["url"].as_str().unwrap().to_owned();
        let a_prefix = format!("t{}.", a.id().as_uuid().simple());
        assert!(url.contains(&format!("?token={a_prefix}")), "{url}");

        // Khách B: không thấy, không hoàn tất, không huỷ được lượt của A.
        for (method, path) in [
            ("GET", format!("/api/v1/files/uploads/{id}")),
            ("POST", format!("/api/v1/files/uploads/{id}/complete")),
            ("DELETE", format!("/api/v1/files/uploads/{id}")),
            ("GET", format!("/api/v1/files/uploads/{id}/parts")),
        ] {
            let request = match method {
                "GET" => app.get(&path),
                "POST" => app.post(&path),
                _ => app.delete(&path),
            };
            let answer = request.token("bob").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{method} {path}");
        }
        // Token của A đổi tiền tố sang B: mở khách B, lượt không có ở đó / chữ ký của khoá A — như sai.
        let swapped = url.replace(&a_prefix, &format!("t{}.", b.id().as_uuid().simple()));
        let sent = app.put(&swapped).bytes(b"abc".to_vec()).send().await.unwrap();
        assert_eq!(sent.status_code(), StatusCode::FORBIDDEN, "{}", sent.text());
        // Gửi kèm header khách B: token vẫn mở khách A.
        let sent = app
            .put(&url)
            .header("autoxide-tenant", "b")
            .bytes(b"abc".to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status_code(), StatusCode::OK, "{}", sent.text());
        let done = app
            .post(&format!("/api/v1/files/uploads/{id}/complete"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
        let shared = app.api::<dyn autoxide_kernel::unstable::storage::Storage>().unwrap();
        let key = format!("tenants/{}/files/{id}", a.id().as_uuid());
        assert!(shared.get(&key).await.unwrap().is_some(), "content under tenant a's prefix");
        let theirs = app.get(&format!("/api/v1/files/{id}")).token("bob").send().await.unwrap();
        assert_eq!(theirs.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Phần gửi về máy chủ có trần thân riêng (cỡ phần lớn nhất), không theo mức chung của request JSON.
#[tokio::test]
async fn phan_lon_hon_muc_chung_van_nhan() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .setting("AUTOXIDE_FILES_UPLOAD_PART_BYTES", "4096")
            .setting("AUTOXIDE_HTTP_BODY_LIMIT_BYTES", "1024")
            .user("ada", 0xada, &["files.upload"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, body) =
            upload_http(&app, "ada", "a.txt", "text/plain", "x".repeat(4096).as_bytes()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let path = format!("/api/v1/files/uploads/{}/parts/1?token=x", Uuid::now_v7());
        let long = app.put(&path).header("content-length", "99999999").send().await.unwrap();
        assert_eq!(long.status_code(), StatusCode::PAYLOAD_TOO_LARGE, "{}", long.text());
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc: người cầm link đúng nhận `tenant_read_only` và không phần nào được giữ; token bịa vẫn như mọi token
/// sai. Khách ghi được lại thì cùng link dùng được.
#[tokio::test]
async fn khach_chi_doc_khong_nhan_noi_dung() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .user_in("a", "ada", 0xada, &["files.upload"])
            .user("platform", 9, &["kernel.tenants.operate", "kernel.tenants.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("a").await.unwrap();
        let start = json!({"name": "a.txt", "content_type": "text/plain", "size": 3});
        let answer =
            app.post("/api/v1/files/uploads").token("ada").json(start).send().await.unwrap();
        let url = answer.json()["data"]["target"]["url"].as_str().unwrap().to_owned();
        let read_only = async |on: bool| {
            let path = format!("/api/v1/kernel/tenants/{}", tenant.id());
            let body = json!({"read_only": on});
            let answer = app.patch(&path).token("platform").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        let put = async |url: &str| {
            let sent = app.put(url).bytes(b"abc".to_vec()).send().await.unwrap();
            (sent.status_code(), sent.json()["code"].as_str().map(str::to_owned))
        };

        read_only(true).await;
        assert_eq!(put(&url).await, (StatusCode::FORBIDDEN, Some("tenant_read_only".to_owned())));
        let made_up = format!("{}.1-00", url.rsplit_once('.').unwrap().0);
        let invalid = (StatusCode::FORBIDDEN, Some("files.upload_link_invalid".to_owned()));
        assert_eq!(put(&made_up).await, invalid);
        let parts = tenant.db().read_latest().find::<crate::entity::PartRow>().all().await;
        assert!(parts.unwrap().is_empty());

        read_only(false).await;
        assert_eq!(put(&url).await, (StatusCode::OK, None));
    })
    .await
    .unwrap();
}

/// Khách bị khoá hay chuyển chỉ đọc trong lúc server chờ nội dung một phần gửi bằng link (khách lấy từ token): không giữ phần đó.
async fn part_while_blocked(state: &'static str) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .user_in("a", "ada", 0xada, &["files.upload", "files.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let start = json!({"name": "a.txt", "content_type": "text/plain", "size": 3});
        let answer =
            app.post("/api/v1/files/uploads").token("ada").json(start).send().await.unwrap();
        let url = answer.json()["data"]["target"]["url"].as_str().unwrap().to_owned();
        let (waiting, changed) =
            (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (waits, ready) = (waiting.clone(), changed.clone());
        let mut rest = Some(b"abc".to_vec());
        let request = app.put(&url).chunks(std::iter::from_fn(move || {
            waits.store(true, Ordering::SeqCst);
            if ready.load(Ordering::SeqCst) { rest.take() } else { Some(Vec::new()) }
        }));
        let step = async {
            while !waiting.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
            if state == "read-only" {
                app.set_read_only("a", true).await.unwrap();
            } else {
                use autoxide_kernel::unstable::db::SqlQueries as _;
                let write =
                    autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
                write
                    .sql("UPDATE kernel_tenants SET status = 'suspended' WHERE id = :id")
                    .bind("id", a.id().as_uuid())
                    .execute()
                    .await
                    .unwrap();
                write.commit().await.unwrap();
                app.registry().invalidate(a.id());
            }
            changed.store(true, Ordering::SeqCst);
            std::future::pending::<()>().await;
        };
        let answer = tokio::select! {
            answer = request.send() => answer.unwrap(),
            () = step => unreachable!(),
        };
        let parts = autoxide_testkit::all_tenants(app.database()).read_latest();
        assert_eq!(parts.find::<crate::entity::PartRow>().count().await.unwrap(), 0);
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{state}: {}", answer.text());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_tam_khoa_giua_luc_gui_phan() {
    part_while_blocked("suspended").await;
}

#[tokio::test]
async fn khach_chi_doc_giua_luc_gui_phan() {
    part_while_blocked("read-only").await;
}
