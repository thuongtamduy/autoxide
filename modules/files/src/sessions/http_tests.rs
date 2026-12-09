//! Test qua REST và MCP của upload session (cả hai database): đúng hợp đồng OpenAPI, giới hạn cỡ phần ở lớp HTTP,
//! hạn mức dung lượng của khách, tool MCP gọi cùng service.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, limit_exceeded,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

fn sha(content: &[u8]) -> String {
    autoxide_kernel::unstable::upload::hex(&Sha256::digest(content))
}

/// Gói giả: dung lượng (`files.storage_bytes`) tối đa `max` byte, cộng các chỗ đang giữ.
struct Storage {
    max: i64,
    held: Mutex<BTreeMap<String, i64>>,
}

#[autoxide_kernel::async_trait]
impl Entitlements for Storage {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().set_limit("files.storage_bytes", Some(self.max))))
    }

    async fn reserve(
        &self,
        _: TenantId,
        limit: &Limit,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        let mut held = self.held.lock().unwrap();
        let used: i64 = held.values().sum();
        if used + amount > self.max {
            return Err(limit_exceeded(limit.key(), used, self.max));
        }
        held.insert(reference.to_owned(), amount);
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, reference: &str) -> Result<(), Error> {
        self.held.lock().unwrap().remove(reference);
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// `ada`: `files.upload` ở khách mặc định; `boss`: `files.manage`; `nobody`: không permission nào; `eve`:
/// `files.upload` ở khách `alpha`, có gói dung lượng 16 byte. Phần tối đa 8 byte, file tối đa 64 byte.
async fn app(test: &TestDatabase) -> (TestApp, Arc<Storage>) {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", uuid::Uuid::now_v7()));
    let plan = Arc::new(Storage { max: 16, held: Mutex::new(BTreeMap::new()) });
    let provider: Arc<dyn Entitlements> = plan.clone();
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_SESSION_MAX_BYTES", "64")
        .setting("AUTOXIDE_FILES_SESSION_PART_MAX_BYTES", "8")
        .tenant("alpha")
        .user("ada", 0xada, &["files.upload"])
        .user("boss", 0xb055, &["files.manage"])
        .user("nobody", 0xb0b, &[])
        .user_in("alpha", "eve", 0xe7e, &["files.upload"])
        .provide::<dyn Entitlements>(provider)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    (app, plan)
}

/// Chạy worker tới khi hàng đợi hết job tới hạn.
async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("the job queue did not empty");
}

fn part_path(id: &str, number: u64, content: &[u8]) -> String {
    format!("/api/v1/files/upload-sessions/{id}/parts/{number}?sha256={}", sha(content))
}

#[tokio::test]
async fn tai_len_tung_phan_qua_rest() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let content = b"hello world, in parts";
        let start = json!({"name": "hello.txt", "content_type": "text/plain", "size": content.len(),
            "part_size": 8, "sha256": sha(content)});
        let answer = app
            .post("/api/v1/files/upload-sessions")
            .token("ada")
            .json(start)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let session = answer.json()["data"].clone();
        let id = session["id"].as_str().unwrap().to_owned();
        assert_eq!(answer.header("location"), format!("/api/v1/files/upload-sessions/{id}"));
        assert_eq!(
            (session["part_count"].as_u64(), session["status"].as_str()),
            (Some(3), Some("pending"))
        );

        // Phần 3 rồi phần 1; phần 2 bị ngắt nên phải gửi lại.
        for number in [3, 1] {
            let chunk =
                &content[(number as usize - 1) * 8..(number as usize * 8).min(content.len())];
            let answer = app
                .put(&part_path(&id, number, chunk))
                .token("ada")
                .bytes(chunk.to_vec())
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.json()["data"]["number"].as_u64(), Some(number));
        }
        let answer = app
            .get(&format!("/api/v1/files/upload-sessions/{id}"))
            .token("ada")
            .send()
            .await
            .unwrap();
        let state = answer.json()["data"].clone();
        assert_eq!(
            (state["received_parts"].as_u64(), state["received_bytes"].as_u64()),
            (Some(2), Some(13))
        );
        let answer = app
            .get(&format!("/api/v1/files/upload-sessions/{id}/parts?limit=1"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"][0]["number"].as_u64(), Some(1));
        let cursor = answer.json()["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let answer = app
            .get(&format!("/api/v1/files/upload-sessions/{id}/parts?limit=1&cursor={cursor}"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"][0]["number"].as_u64(), Some(3));

        let complete = format!("/api/v1/files/upload-sessions/{id}/complete");
        let answer = app.post(&complete).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CONFLICT);
        assert_eq!(answer.json()["code"], "files.upload_session_incomplete");

        let chunk = &content[8..16];
        // Sai SHA-256: không giữ.
        let wrong = format!("/api/v1/files/upload-sessions/{id}/parts/2?sha256={}", sha(b"x"));
        let answer = app.put(&wrong).token("ada").bytes(chunk.to_vec()).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(answer.json()["code"], "files.part_mismatch");
        // Thân lớn hơn phần lớn nhất server nhận: 413 ngay ở lớp HTTP.
        let answer = app
            .put(&part_path(&id, 2, &[0; 9]))
            .token("ada")
            .bytes(vec![0; 9])
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::PAYLOAD_TOO_LARGE);
        let answer = app
            .put(&part_path(&id, 2, chunk))
            .token("nobody")
            .bytes(chunk.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
        // Người khác (cùng permission) không thấy phiên.
        let answer = app
            .put(&part_path(&id, 2, chunk))
            .token("eve")
            .bytes(chunk.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        let answer = app
            .put(&part_path(&id, 2, chunk))
            .token("ada")
            .bytes(chunk.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let answer = app.post(&complete).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        assert_eq!(answer.json()["data"]["status"], "completing");
        assert_eq!(answer.header("location"), format!("/api/v1/files/upload-sessions/{id}"));
        // Phiên đứng yên trong lúc nối: không nhận phần.
        let answer = app
            .put(&part_path(&id, 2, chunk))
            .token("ada")
            .bytes(chunk.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CONFLICT);
        assert_eq!(answer.json()["code"], "files.upload_session_completing");
        // Worker thật chạy job hoàn tất rồi job xoá nội dung phần.
        drain(&app).await;
        let session_path = format!("/api/v1/files/upload-sessions/{id}");
        let answer = app.get(&session_path).token("ada").send().await.unwrap();
        let state = answer.json()["data"].clone();
        assert_eq!(state["status"], "completed", "{state}");
        let file_id = state["file_id"].as_str().unwrap().to_owned();
        assert_eq!(file_id, id);
        let answer =
            app.get(&format!("/api/v1/files/{file_id}")).token("ada").send().await.unwrap();
        assert_eq!(answer.json()["data"]["sha256"].as_str(), Some(sha(content).as_str()));
        let answer = app.post(&complete).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED);
        assert_eq!(answer.json()["data"]["status"], "completed");
        let answer =
            app.get(&format!("/api/v1/files/{file_id}/content")).token("ada").send().await.unwrap();
        assert_eq!(answer.body(), content);

        // Huỷ: phiên khác, của người quản lý gọi hộ.
        let start = json!({"name": "b.txt", "content_type": "text/plain", "size": 3});
        let answer = app
            .post("/api/v1/files/upload-sessions")
            .token("ada")
            .json(start)
            .send()
            .await
            .unwrap();
        let other = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/files/upload-sessions/{other}");
        let answer = app.delete(&path).token("boss").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);
        let answer = app.get(&path).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(answer.json()["code"], "files.upload_session_not_found");

        // Mọi lỗi của đầu vào một lần.
        let bad =
            json!({"name": "", "content_type": "x", "size": 65, "part_size": 9, "sha256": "1"});
        let answer =
            app.post("/api/v1/files/upload-sessions").token("ada").json(bad).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(answer.json()["errors"].as_array().unwrap().len(), 5);
    })
    .await
    .unwrap();
}

/// Hạn mức dung lượng của khách: phiên giữ chỗ theo cỡ khai ngay khi bắt đầu, nên phần tải dở không vượt được
/// hạn mức (phiên thứ hai không còn chỗ thì 403); huỷ trả chỗ; hoàn tất xác nhận chỗ dưới mã của file.
#[tokio::test]
async fn han_muc_dung_luong_cua_khach() {
    TestDatabase::run(async |test| {
        let (app, plan) = app(test).await;
        let start = |size: usize| {
            json!({"name": "a.bin", "content_type": "application/octet-stream", "size": size, "part_size": 8})
        };
        let sessions = "/api/v1/files/upload-sessions";
        let post = async |body: Value| {
            app.post(sessions).token("eve").header("autoxide-tenant", "alpha").json(body).send().await.unwrap()
        };
        let answer = post(start(17)).await;
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{}", answer.text());
        assert_eq!(answer.json()["code"], "limit_exceeded");
        assert!(plan.held.lock().unwrap().is_empty());

        // Hạn mức 16 byte: một phiên 12 byte giữ chỗ; phiên thứ hai (dù chưa gửi phần nào) không còn chỗ.
        let answer = post(start(12)).await;
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        let reference = format!("files.file:{id}");
        assert_eq!(plan.held.lock().unwrap().get(&reference), Some(&12));
        for _ in 0..3 {
            let answer = post(start(12)).await;
            assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{}", answer.text());
        }
        // Huỷ trả chỗ.
        let answer = post(start(4)).await;
        let small = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("{sessions}/{small}");
        let answer =
            app.delete(&path).token("eve").header("autoxide-tenant", "alpha").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(plan.held.lock().unwrap().len(), 1);

        let content = [7u8; 12];
        for (number, chunk) in content.chunks(8).enumerate() {
            let answer = app
                .put(&part_path(&id, number as u64 + 1, chunk))
                .token("eve")
                .header("autoxide-tenant", "alpha")
                .bytes(chunk.to_vec())
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }
        let complete = format!("{sessions}/{id}/complete");
        let answer =
            app.post(&complete).token("eve").header("autoxide-tenant", "alpha").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        drain(&app).await;
        let answer = app
            .get(&format!("/api/v1/files/{id}"))
            .token("eve")
            .header("autoxide-tenant", "alpha")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let held: Vec<(String, i64)> = plan.held.lock().unwrap().clone().into_iter().collect();
        assert_eq!(held, [(reference, 12)]);
    })
    .await
    .unwrap();
}

/// Tool MCP đi cùng service: bắt đầu, gửi phần (base64), xem tiến độ, liệt kê phần, hoàn tất, huỷ.
#[tokio::test]
async fn tai_len_tung_phan_qua_mcp() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let client = app.mcp("ada").await.unwrap();
        let call = async |name: &str, arguments: Value| -> Value {
            client.call_tool(tool(name, arguments)).await.unwrap().structured_content.unwrap()
        };
        let content = b"hello mcp";
        let session = call(
            "files.start_upload_session",
            json!({"name": "a.txt", "content_type": "text/plain", "size": 9, "part_size": 5}),
        )
        .await;
        let id = session["data"]["id"].clone();
        assert!(id.is_string(), "{session}");
        for (number, chunk) in content.chunks(5).enumerate() {
            let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
            let part = call(
                "files.upload_part",
                json!({"id": id, "number": number + 1, "sha256": sha(chunk), "content_base64": encoded}),
            )
            .await;
            assert_eq!(part["data"]["size"].as_u64(), Some(chunk.len() as u64), "{part}");
        }
        let state = call("files.get_upload_session", json!({"id": id})).await;
        assert_eq!(state["data"]["received_parts"].as_u64(), Some(2));
        let parts = call("files.list_upload_parts", json!({"id": id, "limit": 1})).await;
        assert_eq!(parts["data"][0]["number"].as_u64(), Some(1));
        assert!(parts["pagination"]["next_cursor"].is_string());
        let state = call("files.complete_upload_session", json!({"id": id})).await;
        assert_eq!(state["data"]["status"], "completing", "{state}");
        drain(&app).await;
        let state = call("files.get_upload_session", json!({"id": id})).await;
        assert_eq!(state["data"]["file_id"], id, "{state}");

        let other = call(
            "files.start_upload_session",
            json!({"name": "b.txt", "content_type": "text/plain", "size": 1}),
        )
        .await;
        let cancelled = call("files.cancel_upload_session", json!({"id": other["data"]["id"]})).await;
        assert_eq!(cancelled["data"]["deleted"], other["data"]["id"], "{cancelled}");
    })
    .await
    .unwrap();
}
