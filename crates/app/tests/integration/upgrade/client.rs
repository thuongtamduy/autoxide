//! Client HTTP của test nâng cấp: gọi API của bản cũ và bản hiện tại, đăng nhập (kể cả bước TOTP), tải file lên / xuống.

use super::*;

/// Một request tới máy chủ đang chạy; thân trả về đọc thành JSON (rỗng: `null`).
pub(super) struct Api {
    pub(super) http: reqwest::Client,
    pub(super) base: String,
    /// Secret TOTP của quản trị viên (bật ở bản cũ hay sau khi nâng, xem `mfa`) và bước 30 giây của mã
    /// vừa dùng — máy chủ không nhận lại mã của bước đã dùng.
    pub(super) totp: Mutex<Option<(String, u64)>>,
}

pub(super) struct Answer {
    pub(super) status: u16,
    pub(super) etag: Option<String>,
    pub(super) body: Value,
}

pub(super) enum Body {
    Json(Value),
    Bytes(&'static str, Vec<u8>),
}

impl Api {
    pub(super) fn new(port: u16) -> Self {
        // Mọi kết nối TLS của chương trình dùng một provider rustls (`aws-lc-rs`, `kernel::tls`).
        autoxide_kernel::unstable::tls::install_crypto_provider();
        Api {
            http: reqwest::Client::new(),
            base: format!("http://127.0.0.1:{port}"),
            totp: Mutex::new(None),
        }
    }

    pub(super) async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Body>,
    ) -> Answer {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        // POST cần quyền bắt buộc `Idempotency-Key` từ bản này; bản cũ bỏ qua header lạ. Mỗi lượt gọi một khoá
        // mới — bài này không gọi lại cùng một lệnh. Test tự đặt khoá qua `headers` thì dùng khoá đó.
        let sets_key = headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("idempotency-key"));
        let new_key = (method == reqwest::Method::POST && !sets_key)
            .then(|| uuid::Uuid::now_v7().to_string());
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(key) = &new_key {
            request = request.header("idempotency-key", key.as_str());
        }
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        match body {
            Some(Body::Json(value)) => {
                request = request
                    .header("content-type", "application/json")
                    .body(serde_json::to_vec(&value).unwrap());
            }
            Some(Body::Bytes(media, bytes)) => {
                request = request.header("content-type", media).body(bytes);
            }
            None => {}
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let etag =
            response.headers().get("etag").and_then(|value| value.to_str().ok()).map(str::to_owned);
        let bytes = response.bytes().await.unwrap();
        let body =
            if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
        Answer { status, etag, body }
    }

    pub(super) async fn get(&self, path: &str, token: &str) -> Answer {
        self.call("GET", path, Some(token), &[], None).await
    }

    pub(super) async fn post(&self, path: &str, token: Option<&str>, body: Value) -> Answer {
        self.call("POST", path, token, &[], Some(Body::Json(body))).await
    }

    /// Chờ `/health/ready` trả 200 (máy chủ đã nghe và database đã sẵn sàng).
    pub(super) async fn wait_ready(&self, describe: impl Fn() -> String) {
        let started = Instant::now();
        loop {
            if let Ok(response) = self.http.get(format!("{}/health/ready", self.base)).send().await
                && response.status().as_u16() == 200
            {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "server not ready:\n{}",
                describe()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    pub(super) async fn login(&self) -> (String, String) {
        let login = self
            .post("/api/v1/auth/login", None, json!({"email": EMAIL, "password": PASSWORD}))
            .await;
        // Sau khi bật TOTP: bước hai `POST /login/mfa`.
        let login = if login.status == 202 {
            let body = json!({"mfa_token": login.body["data"]["mfa_token"], "code": self.totp_code().await});
            self.post("/api/v1/auth/login/mfa", None, body).await
        } else {
            login
        };
        assert_eq!(login.status, 200, "{}", login.body);
        let data = &login.body["data"];
        (
            data["access_token"].as_str().unwrap().to_owned(),
            data["refresh_token"].as_str().unwrap().to_owned(),
        )
    }

    /// Tải `content` lên module `files`. Trả ID. Bản này: một đường chung — bắt đầu lượt, PUT nội dung tới đích được
    /// cấp (link về chính máy chủ khi lưu trên ổ đĩa, không cần đăng nhập), hoàn tất. Bản cũ chưa có đường đó (bắt đầu
    /// lượt trả 4xx) thì nhận nội dung thô ở `POST /api/v1/files?name=`.
    pub(super) async fn upload_file(&self, token: &str, name: &str, content: &[u8]) -> String {
        let start = json!({"name": name, "content_type": "application/octet-stream", "size": content.len()});
        let started = self.post("/api/v1/files/uploads", Some(token), start).await;
        if started.status != 201 {
            let created = self
                .call(
                    "POST",
                    &format!("/api/v1/files?name={name}"),
                    Some(token),
                    &[],
                    Some(Body::Bytes("application/octet-stream", content.to_vec())),
                )
                .await;
            assert_eq!(created.status, 201, "upload {name}: {}", created.body);
            return created.body["data"]["id"].as_str().unwrap().to_owned();
        }
        let id = started.body["data"]["id"].as_str().unwrap().to_owned();
        let url = started.body["data"]["target"]["url"].as_str().unwrap();
        let path = url.strip_prefix(&self.base).unwrap_or(url).to_owned();
        let sent = self
            .call(
                "PUT",
                &path,
                None,
                &[],
                Some(Body::Bytes("application/octet-stream", content.to_vec())),
            )
            .await;
        assert_eq!(sent.status, 200, "send {name}: {}", sent.body);
        let done = self
            .call("POST", &format!("/api/v1/files/uploads/{id}/complete"), Some(token), &[], None)
            .await;
        assert_eq!(done.status, 200, "complete {name}: {}", done.body);
        id
    }

    /// Nội dung một file (`GET /api/v1/files/{id}/content`): trạng thái và các byte, không đọc thành JSON.
    pub(super) async fn download(&self, id: &str, token: &str) -> (u16, Vec<u8>) {
        let response = self
            .http
            .get(format!("{}/api/v1/files/{id}/content", self.base))
            .header("authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, response.bytes().await.unwrap().to_vec())
    }
}
