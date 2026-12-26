//! Tải một file lên qua đường chung của module `files`, như một client: bắt đầu lượt (`POST /api/v1/files/uploads`),
//! gửi từng phần tới đích được cấp (link về chính API khi file lưu trên ổ đĩa, không cần đăng nhập), rồi hoàn tất.
//! Trả mã trạng thái và thân JSON của lần hoàn tất (`data.id` là id của file), hay của bước đầu tiên hỏng.

use autoxide_testkit::TestApp;
use autoxide_testkit::http::Method;
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::serve::call;
use crate::runtime::Runtime;

/// Qua `TestApp`, đăng nhập bằng `token`.
pub(crate) async fn upload(
    app: &TestApp,
    token: &str,
    name: &str,
    content_type: &str,
    content: &[u8],
) -> (u16, Value) {
    upload_in(app, None, token, name, content_type, content).await
}

/// Như [`upload`], ở khách `tenant`; `None`: không nêu khách, tức khách của `token`.
pub(crate) async fn upload_in(
    app: &TestApp,
    tenant: Option<&str>,
    token: &str,
    name: &str,
    content_type: &str,
    content: &[u8],
) -> (u16, Value) {
    let start = json!({"name": name, "content_type": content_type, "size": content.len()});
    let request = |method: Method, path: &str| {
        let request = app.request(method, path).token(token);
        match tenant {
            Some(tenant) => request.header("autoxide-tenant", tenant),
            None => request,
        }
    };
    let answer = request(Method::POST, "/api/v1/files/uploads").json(start).send().await.unwrap();
    if answer.status_code().as_u16() != 201 {
        return (answer.status_code().as_u16(), answer.json());
    }
    let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
    let parts = request(Method::GET, &format!("/api/v1/files/uploads/{id}/parts?limit=200"));
    let parts = parts.send().await.unwrap().json();
    let mut start = 0;
    for part in parts["data"].as_array().unwrap() {
        let end = start + usize::try_from(part["size"].as_u64().unwrap()).unwrap();
        let url = part["target"]["url"].as_str().unwrap();
        let sent = app.put(url).bytes(content[start..end].to_vec()).send().await.unwrap();
        if sent.status_code().as_u16() != 200 {
            return (sent.status_code().as_u16(), sent.json());
        }
        start = end;
    }
    let answer = request(Method::POST, &format!("/api/v1/files/uploads/{id}/complete"));
    let answer = answer.send().await.unwrap();
    (answer.status_code().as_u16(), answer.json())
}

/// Qua chương trình thật (`serve::start`); `authorization` là giá trị header cùng tên.
pub(crate) async fn upload_runtime(
    runtime: &Runtime,
    authorization: &str,
    name: &str,
    content_type: &str,
    content: &[u8],
) -> (u16, Value) {
    let json_headers = [("authorization", authorization), ("content-type", "application/json")];
    let start = json!({"name": name, "content_type": content_type, "size": content.len()});
    let body = start.to_string().into_bytes();
    let (status, _, started) =
        call(runtime, "POST", "/api/v1/files/uploads", &json_headers, body).await;
    if status != StatusCode::CREATED {
        return (status.as_u16(), started);
    }
    let id = started["data"]["id"].as_str().unwrap().to_owned();
    let headers = [("authorization", authorization)];
    let path = format!("/api/v1/files/uploads/{id}/parts?limit=200");
    let (_, _, parts) = call(runtime, "GET", &path, &headers, Vec::new()).await;
    let mut start = 0;
    for part in parts["data"].as_array().unwrap() {
        let end = start + usize::try_from(part["size"].as_u64().unwrap()).unwrap();
        let url = part["target"]["url"].as_str().unwrap();
        let bytes = content[start..end].to_vec();
        let (status, _, sent) = call(runtime, "PUT", url, &[], bytes).await;
        if status != StatusCode::OK {
            return (status.as_u16(), sent);
        }
        start = end;
    }
    let path = format!("/api/v1/files/uploads/{id}/complete");
    let (status, _, done) = call(runtime, "POST", &path, &headers, Vec::new()).await;
    (status.as_u16(), done)
}
