//! Test qua HTTP (router thật của kernel, cùng module `antispam` thật, một module `content` giả
//! đăng ký loại đích và khai event) và MCP (client thật): câu trả lời công khai giống hệt cho bài
//! bị giữ / dính bẫy / quá nhiều lần, gửi lại cùng token, phần công khai không lộ email hay dấu
//! vết IP, XSS, `If-Match` bắt buộc, sửa / xoá bằng token sửa, báo cáo, cấm, đích, xuất / xoá
//! theo email, giới hạn thân request, tool MCP. Gate chạy trên cả SQLite và Postgres.

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::resource::{ResourceChange, ResourceEvent};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, tool};
use serde_json::{Value, json};

use crate::testing::{Entries, FakeMailer};

/// Module `content` giả: đăng ký loại đích `content.entry` và khai hai event mà `comments` nghe.
struct TestContent;

impl Module for TestContent {
    fn manifest(&self) -> Manifest {
        Manifest::new("content", "")
            .events([
                EventInfo::new("content.entry_archived", "Archived."),
                EventInfo::new("content.entry_deleted", "Deleted."),
            ])
            .resource_events([
                ResourceEvent::new(
                    "content.entry_archived",
                    "content.entry",
                    ResourceChange::Closed,
                ),
                ResourceEvent::new(
                    "content.entry_deleted",
                    "content.entry",
                    ResourceChange::Removed,
                ),
            ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("content.entry", Arc::new(Entries))
    }
}

/// Token → permission: `admin` mọi quyền của module; `reader` chỉ đọc; `member` bình luận khi
/// đăng nhập. Bên gửi mail là bản giả, thay cho module `mail`.
async fn app(test: &TestDatabase) -> TestApp {
    let mailer: Arc<dyn Mailer> = Arc::new(FakeMailer::default());
    TestApp::builder(test)
        // Không chờ 3 giây giữa lấy token và gửi.
        .setting("AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS", "0")
        .setting("AUTOXIDE_COMMENTS_PER_EMAIL_PER_HOUR", "3")
        .setting("AUTOXIDE_COMMENTS_VERIFY_URL", "https://www.example.com/verify?token={token}")
        .setting("AUTOXIDE_COMMENTS_UNSUBSCRIBE_URL", "https://www.example.com/stop?token={token}")
        .user(
            "admin",
            1,
            &[
                "comments.post",
                "comments.read",
                "comments.moderate",
                "comments.manage",
                "comments.export",
                "comments.read_personal",
            ],
        )
        .user("reader", 2, &["comments.read"])
        .user("member", 3, &["comments.post"])
        .provide::<dyn Mailer>(mailer)
        .module(TestContent)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// `code` của lỗi trong thân câu trả lời.
trait Code {
    fn code(&self) -> Option<String>;
}

impl Code for TestResponse {
    fn code(&self) -> Option<String> {
        self.json()["code"].as_str().map(str::to_owned)
    }
}

/// Gửi request tới `/api/v1{uri}`; `who`: token (`None`: không đăng nhập).
async fn send(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> TestResponse {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}"));
    if let Some(who) = who {
        request = request.token(who);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request.send().await.unwrap()
}

async fn form_token(app: &TestApp) -> String {
    let issued =
        send(app, "GET", "/antispam/token?scope=comments:content.entry", None, &[], None).await;
    assert_eq!(issued.status_code(), StatusCode::OK, "{}", issued.json());
    issued.json()["data"]["token"].as_str().unwrap().to_owned()
}

/// Các khoá của `data` trong câu trả lời, để so hình dạng.
fn shape(answer: &TestResponse) -> Vec<String> {
    let mut keys: Vec<String> =
        answer.json()["data"].as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

fn comment(token: &str, name: &str, email: &str, body: &str) -> Value {
    json!({
        "target_type": "content.entry", "target_id": "public-1",
        "author_name": name, "email": email, "body": body, "form_token": token
    })
}

/// Vòng đời qua HTTP.
#[tokio::test]
async fn vong_doi_qua_http() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let settings = send(&app, "GET", "/comments/public/settings", None, &[], None).await;
        assert_eq!(settings.status_code(), StatusCode::OK);
        assert_eq!(settings.json()["data"]["reply_mails"], true);
        assert_eq!(settings.json()["data"]["guests_allowed"], true);

        // Bài thật của khách: chờ duyệt (mặc định `pre`), có token sửa, `Location`.
        let xss = "<script>alert(1)</script> <img src=x onerror=alert(1)> javascript:alert(1) https://ok.example";
        let token = form_token(&app).await;
        let held = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&token, "Ada", "ada@example.com", xss))).await;
        assert_eq!(held.status_code(), StatusCode::CREATED, "{}", held.json());
        let id = held.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(held.header("location"), format!("/api/v1/comments/public/comments/{id}"));
        assert_eq!(held.json()["data"]["status"], "pending");
        for private in ["ada@example.com", "ip_fingerprint", "hold_reason", "moderation"] {
            assert!(!held.text().contains(private), "the answer shows `{private}`");
        }
        // Gửi lại cùng token: cùng bình luận.
        let again = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&token, "Ada", "ada@example.com", xss))).await;
        assert_eq!((again.status_code(), again.json()["data"]["id"].as_str()), (StatusCode::CREATED, Some(id.as_str())));
        // Token sửa mới thay token cũ (máy chủ chỉ giữ bản băm).
        let edit_token = again.json()["data"]["edit_token"].as_str().unwrap().to_owned();
        assert_ne!(Some(edit_token.as_str()), held.json()["data"]["edit_token"].as_str());

        // Dính bẫy, quá nhiều lần với một email (giới hạn 3/giờ; gửi lại cùng token KHÔNG đếm,
        // để không ai khoá được email của người khác): câu trả lời y hệt.
        let mut trapped = comment(&form_token(&app).await, "Bot", "bot@example.com", "spam");
        trapped["trap"] = json!("http://spam.example");
        let trapped = send(&app, "POST", "/comments/public/comments", None, &[], Some(trapped)).await;
        assert_eq!((trapped.status_code(), shape(&trapped), &trapped.json()["data"]["status"]), (held.status_code(), shape(&held), &held.json()["data"]["status"]));
        assert_eq!(trapped.header("location").len(), held.header("location").len());
        let second = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&form_token(&app).await, "Ada", "ada@example.com", "Lần hai"))).await;
        assert_eq!(second.status_code(), StatusCode::CREATED);
        let third = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&form_token(&app).await, "Ada", "ada@example.com", "Lần ba"))).await;
        assert_eq!(third.status_code(), StatusCode::CREATED);
        let limited = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&form_token(&app).await, "Ada", "ada@example.com", "Lần bốn"))).await;
        assert_eq!((limited.status_code(), shape(&limited), &limited.json()["data"]["status"]), (held.status_code(), shape(&held), &held.json()["data"]["status"]));

        // Lỗi thật thì rõ ràng.
        let no_token = json!({"target_type": "content.entry", "target_id": "public-1", "author_name": "A", "body": "x"});
        let missing = send(&app, "POST", "/comments/public/comments", None, &[], Some(no_token)).await;
        assert_eq!((missing.status_code(), missing.code().as_deref()), (StatusCode::BAD_REQUEST, Some("antispam.token_missing")));
        let invalid = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&form_token(&app).await, "", "nope", ""))).await;
        assert_eq!(invalid.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(invalid.json()["errors"].as_array().unwrap().len(), 3);
        let unknown = send(&app, "POST", "/comments/public/comments", None, &[], Some(json!({"target_type": "forms.form", "target_id": "1", "author_name": "A", "body": "x", "form_token": "t"}))).await;
        assert_eq!((unknown.status_code(), unknown.code().as_deref()), (StatusCode::NOT_FOUND, Some("comments.target_not_found")));
        let huge = comment("t", "A", "a@example.com", &"x".repeat(200_000));
        assert_eq!(send(&app, "POST", "/comments/public/comments", None, &[], Some(huge)).await.status_code(), StatusCode::PAYLOAD_TOO_LARGE);

        // Chưa duyệt: không có gì công khai.
        let thread_uri = "/comments/public/threads?target_type=content.entry&target_id=public-1";
        let empty = send(&app, "GET", thread_uri, None, &[], None).await;
        assert_eq!(empty.json()["data"], json!([]));
        assert_eq!(send(&app, "GET", &format!("/comments/public/comments/{id}"), None, &[], None).await.status_code(), StatusCode::NOT_FOUND);

        // Hàng chờ và duyệt: `If-Match` bắt buộc.
        let queue = send(&app, "GET", "/comments?q=ok.example", Some("reader"), &[], None).await;
        assert_eq!(queue.status_code(), StatusCode::OK, "{}", queue.json());
        // Thiếu `comments.read_personal`: email người viết đã che (bước 54 P8); có thì thấy đủ.
        assert_eq!(queue.json()["data"][0]["author_email"], "a•••@example.com");
        let full = send(&app, "GET", "/comments?q=ok.example", Some("admin"), &[], None).await;
        assert_eq!(full.json()["data"][0]["author_email"], "ada@example.com");
        // Vân tay mạng của người viết cũng che (như ở `forms`). Request của test không mang địa chỉ: đặt thẳng.
        {

            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            write.sql("UPDATE comments_comments SET ip_fingerprint = 'fp-ada-1'").execute().await.unwrap();
            write.commit().await.unwrap();
        }
        let queue = send(&app, "GET", "/comments?q=ok.example", Some("reader"), &[], None).await;
        assert_eq!(queue.json()["data"][0]["ip_fingerprint"], "•••", "{}", queue.json());
        let full = send(&app, "GET", "/comments?q=ok.example", Some("admin"), &[], None).await;
        assert_eq!(full.json()["data"][0]["ip_fingerprint"], "fp-ada-1");
        assert_eq!(send(&app, "GET", "/comments", None, &[], None).await.status_code(), StatusCode::UNAUTHORIZED);
        let one = send(&app, "GET", &format!("/comments/{id}"), Some("reader"), &[], None).await;
        let etag = one.header("etag").to_owned();
        let approve = json!({"status": "published"});
        assert_eq!(send(&app, "PATCH", &format!("/comments/{id}"), Some("admin"), &[], Some(approve.clone())).await.status_code(), StatusCode::PRECONDITION_REQUIRED);
        assert_eq!(send(&app, "PATCH", &format!("/comments/{id}"), Some("reader"), &[("if-match", &etag)], Some(approve.clone())).await.status_code(), StatusCode::FORBIDDEN);
        let approved = send(&app, "PATCH", &format!("/comments/{id}"), Some("admin"), &[("if-match", &etag)], Some(approve.clone())).await;
        assert_eq!((approved.status_code(), approved.json()["data"]["status"].as_str()), (StatusCode::OK, Some("published")));
        assert_eq!(send(&app, "PATCH", &format!("/comments/{id}"), Some("admin"), &[("if-match", &etag)], Some(json!({"status": "spam"}))).await.status_code(), StatusCode::PRECONDITION_FAILED);

        // Công khai: HTML an toàn, không email / dấu vết IP.
        let thread = send(&app, "GET", thread_uri, None, &[], None).await;
        assert_eq!(thread.status_code(), StatusCode::OK);
        let html = thread.json()["data"][0]["body_html"].as_str().unwrap().to_owned();
        assert!(!html.contains("<script") && !html.contains("<img") && !html.contains("href=\"javascript"), "{html}");
        assert!(html.contains("<a href=\"https://ok.example\" rel=\"nofollow ugc noopener\">"), "{html}");
        assert_eq!(thread.json()["data"][0]["author"], json!({"kind": "guest", "name": "Ada"}));
        for private in ["ada@example.com", "ip_fingerprint", "hold_reason", "author_email"] {
            assert!(!thread.text().contains(private), "the thread shows `{private}`");
        }
        let counts = send(&app, "GET", "/comments/public/counts?target_type=content.entry&target_ids=public-1,public-2", None, &[], None).await;
        assert_eq!(counts.json()["data"], json!([{"target_id": "public-1", "count": 1, "thread_count": 1}, {"target_id": "public-2", "count": 0, "thread_count": 0}]));
        let target = send(&app, "GET", "/comments/public/targets/content.entry/public-1", None, &[], None).await;
        assert_eq!((target.json()["data"]["state"].as_str(), target.json()["data"]["comment_count"].as_i64(), &target.json()["data"]["pending_count"]), (Some("open"), Some(1), &Value::Null));

        // Sửa và xoá bằng token sửa; báo cáo.
        let edit = send(&app, "PATCH", &format!("/comments/public/comments/{id}"), None, &[], Some(json!({"body": "Đã sửa", "edit_token": edit_token}))).await;
        assert_eq!((edit.status_code(), edit.json()["data"]["body"].as_str(), edit.json()["data"]["status"].as_str()), (StatusCode::OK, Some("Đã sửa"), Some("pending")));
        // Khách ở chế độ `pre`: bản sửa chờ duyệt lại.
        let etag = send(&app, "GET", &format!("/comments/{id}"), Some("reader"), &[], None).await.header("etag").to_owned();
        assert_eq!(send(&app, "PATCH", &format!("/comments/{id}"), Some("admin"), &[("if-match", &etag)], Some(approve.clone())).await.status_code(), StatusCode::OK);
        let wrong = send(&app, "PATCH", &format!("/comments/public/comments/{id}"), None, &[], Some(json!({"body": "x", "edit_token": "nope"}))).await;
        assert_eq!((wrong.status_code(), wrong.code().as_deref()), (StatusCode::FORBIDDEN, Some("comments.not_author")));
        let report = send(&app, "POST", &format!("/comments/public/comments/{id}/reports"), None, &[], Some(json!({"reason": "abuse", "note": "rude"}))).await;
        assert_eq!((report.status_code(), report.json()["data"]["received"].as_bool()), (StatusCode::OK, Some(true)));
        let reports = send(&app, "GET", &format!("/comments/{id}/reports"), Some("reader"), &[], None).await;
        assert_eq!(reports.json()["data"][0]["reason"], "abuse");

        // Người dùng: tên hiển thị trước, lần đầu chờ duyệt.
        let body = json!({"target_type": "content.entry", "target_id": "public-1", "body": "Của thành viên"});
        let no_name = send(&app, "POST", "/comments/public/comments", Some("member"), &[], Some(body.clone())).await;
        assert_eq!((no_name.status_code(), no_name.code().as_deref()), (StatusCode::CONFLICT, Some("comments.profile_required")));
        let named = send(&app, "PUT", "/comments/profile", Some("member"), &[], Some(json!({"display_name": "Member One"}))).await;
        assert_eq!((named.status_code(), named.json()["data"]["display_name"].as_str()), (StatusCode::OK, Some("Member One")));
        let got = send(&app, "GET", "/comments/profile", Some("member"), &[], None).await;
        assert_eq!((got.status_code(), got.json()["data"]["display_name"].as_str()), (StatusCode::OK, Some("Member One")));
        assert_eq!(send(&app, "GET", "/comments/profile", Some("reader"), &[], None).await.status_code(), StatusCode::FORBIDDEN);
        let mine = send(&app, "POST", "/comments/public/comments", Some("member"), &[], Some(body)).await;
        assert_eq!((mine.status_code(), mine.json()["data"]["status"].as_str(), &mine.json()["data"]["edit_token"]), (StatusCode::CREATED, Some("pending"), &Value::Null));
        let mine = mine.json()["data"]["id"].as_str().unwrap().to_owned();
        let deleted = send(&app, "POST", &format!("/comments/public/comments/{mine}/delete"), Some("member"), &[], Some(json!({}))).await;
        assert_eq!(deleted.status_code(), StatusCode::OK, "{}", deleted.json());

        // Cấm.
        let ban = send(&app, "POST", "/comments/bans", Some("admin"), &[], Some(json!({"kind": "email", "value": "bad@example.com", "reason": "Spam"}))).await;
        assert_eq!(ban.status_code(), StatusCode::CREATED, "{}", ban.json());
        let ban_id = ban.json()["data"]["id"].as_str().unwrap().to_owned();
        let banned = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&form_token(&app).await, "Bad", "bad@example.com", "hi"))).await;
        assert_eq!((banned.status_code(), banned.code().as_deref()), (StatusCode::FORBIDDEN, Some("comments.banned")));
        let bans = send(&app, "GET", "/comments/bans?active=true", Some("admin"), &[], None).await;
        assert_eq!(bans.json()["data"].as_array().unwrap().len(), 1);
        assert_eq!(send(&app, "GET", "/comments/bans", Some("reader"), &[], None).await.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(send(&app, "DELETE", &format!("/comments/bans/{ban_id}"), Some("admin"), &[], None).await.status_code(), StatusCode::NO_CONTENT);

        // Đóng đích.
        let closed = send(&app, "PUT", "/comments/targets/content.entry/public-1", Some("admin"), &[], Some(json!({"state": "closed"}))).await;
        assert_eq!((closed.status_code(), closed.json()["data"]["state"].as_str()), (StatusCode::OK, Some("closed")));
        let late = send(&app, "POST", "/comments/public/comments", None, &[], Some(comment(&form_token(&app).await, "Cid", "cid@example.com", "Muộn"))).await;
        assert_eq!((late.status_code(), late.code().as_deref()), (StatusCode::CONFLICT, Some("comments.target_closed")));
        let admin_target = send(&app, "GET", "/comments/targets/content.entry/public-1", Some("reader"), &[], None).await;
        assert!(!admin_target.header("etag").is_empty());
        assert!(admin_target.json()["data"]["pending_count"].is_number());

        // Xác minh / huỷ theo dõi bằng token lạ.
        let bad = send(&app, "POST", "/comments/public/verify", None, &[], Some(json!({"token": "nope"}))).await;
        assert_eq!((bad.status_code(), bad.code().as_deref()), (StatusCode::BAD_REQUEST, Some("comments.link_invalid")));
        let stop = send(&app, "POST", "/comments/public/unsubscribe", None, &[], Some(json!({"token": "nope"}))).await;
        assert_eq!(stop.json()["data"]["unsubscribed"], true);

        // Xuất / xoá theo email; xoá hẳn.
        let data = send(&app, "GET", "/comments/data?email=ADA@example.com", Some("admin"), &[], None).await;
        assert_eq!(data.status_code(), StatusCode::OK, "{}", data.json());
        assert_eq!(data.json()["data"]["comments"].as_array().unwrap().len(), 3);
        assert_eq!(send(&app, "GET", "/comments/data?email=ada@example.com", Some("reader"), &[], None).await.status_code(), StatusCode::FORBIDDEN);
        let erased = send(&app, "DELETE", "/comments/data?email=ada@example.com", Some("admin"), &[], None).await;
        assert_eq!(erased.json()["data"]["cleared"], 3);
        let purged = send(&app, "DELETE", &format!("/comments/{id}"), Some("admin"), &[], None).await;
        assert_eq!(purged.json()["data"]["deleted"], 1);
        assert_eq!(send(&app, "GET", &format!("/comments/{id}"), Some("admin"), &[], None).await.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Tool MCP qua client thật: người chỉ đọc chỉ thấy tool đọc; duyệt cần `version` đúng; đóng đích.
#[tokio::test]
async fn tool_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        assert!(app.modules().names().contains(&"comments"));
        let token = form_token(&app).await;
        let sent = send(
            &app,
            "POST",
            "/comments/public/comments",
            None,
            &[],
            Some(comment(&token, "Ada", "ada@example.com", "Chờ duyệt")),
        )
        .await;
        let id = sent.json()["data"]["id"].clone();

        let client = async |who: &str| app.mcp(who).await.unwrap();
        let reader = client("reader").await;
        let mut names: Vec<String> = reader
            .list_all_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "comments.get",
                "comments.queue",
                "comments.unanswered",
                "kernel.current_tenant",
                "kernel.decide_approval",
                "kernel.list_approvals",
                "kernel.list_custom_fields",
                "kernel.navigation"
            ]
        );
        reader.cancel().await.unwrap();

        let admin = client("admin").await;
        let tools = admin.list_all_tools().await.unwrap();
        assert_eq!(tools.len(), 11, "with `kernel.current_tenant` and `kernel.navigation`");
        for tool in &tools {
            assert!(
                !serde_json::to_string(&tool.input_schema).unwrap().contains("$ref"),
                "{} has a $ref",
                tool.name
            );
        }
        let call = async |name: &str, arguments: Value| {
            let result = admin.call_tool(tool(name, arguments)).await.unwrap();
            (result.is_error == Some(true), result.structured_content.unwrap_or(Value::Null))
        };
        let (failed, queue) = call("comments.queue", json!({"q": "cho duyet"})).await;
        assert!(!failed, "{queue}");
        assert_eq!(queue["data"][0]["id"], id);
        let (_, one) = call("comments.get", json!({"id": id})).await;
        let version = one["data"]["version"].as_str().unwrap().to_owned();
        assert_eq!(one["data"]["author_email"], "ada@example.com");
        // Tool MCP đi cùng service với REST: người thiếu `comments.read_personal` thấy email đã che.
        let reader = client("reader").await;
        let masked = reader.call_tool(tool("comments.get", json!({"id": id}))).await.unwrap();
        let masked = masked.structured_content.unwrap_or(Value::Null);
        assert_eq!(masked["data"]["author_email"], "a•••@example.com", "{masked}");
        // Bình luận này không có vân tay mạng; che vân tay đã thử qua REST ở `vong_doi_qua_http`.
        assert!(
            matches!(masked["data"]["ip_fingerprint"].as_str(), None | Some("•••")),
            "{masked}"
        );
        let (missing, _) =
            call("comments.moderate", json!({"id": id, "status": "published"})).await;
        assert!(missing, "`version` is required");
        let (bad, _) =
            call("comments.moderate", json!({"id": id, "status": "gone", "version": version}))
                .await;
        assert!(bad, "unknown status");
        let (failed, approved) =
            call("comments.moderate", json!({"id": id, "status": "published", "version": version}))
                .await;
        assert!(!failed, "{approved}");
        assert_eq!(approved["data"]["status"], "published");

        // Hỏi đáp: câu hỏi chưa trả lời, trả lời bằng tài khoản của người gọi.
        let (failed, open) =
            call("comments.unanswered", json!({"target_type": "content.entry"})).await;
        assert!(!failed, "{open}");
        assert_eq!(open["data"][0]["id"], id);
        let (no_profile, refused) =
            call("comments.answer", json!({"id": id, "body": "Trả lời"})).await;
        assert!(no_profile, "a display name is needed first: {refused}");
        let named = send(
            &app,
            "PUT",
            "/comments/profile",
            Some("admin"),
            &[],
            Some(json!({"display_name": "Quản trị"})),
        )
        .await;
        assert_eq!(named.status_code(), StatusCode::OK, "{}", named.json());
        let (failed, answer) = call("comments.answer", json!({"id": id, "body": "Trả lời"})).await;
        assert!(!failed, "{answer}");
        assert_eq!(
            (answer["data"]["parent_id"].clone(), answer["data"]["status"].as_str()),
            (id.clone(), Some("published"))
        );
        let (_, open) = call("comments.unanswered", json!({})).await;
        assert_eq!(open["data"], json!([]), "answered now");
        let listed = send(
            &app,
            "GET",
            "/comments?status=published&unanswered=true",
            Some("reader"),
            &[],
            None,
        )
        .await;
        assert_eq!(listed.json()["data"], json!([]));
        let wrong =
            send(&app, "GET", "/comments?unanswered=maybe", Some("reader"), &[], None).await;
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let found = send(
            &app,
            "GET",
            "/comments/public/threads?target_type=content.entry&target_id=public-1&q=CHO%20DUYET",
            None,
            &[],
            None,
        )
        .await;
        assert_eq!(found.json()["data"][0]["id"], id, "{}", found.json());
        let too_long = send(
            &app,
            "GET",
            &format!(
                "/comments/public/threads?target_type=content.entry&target_id=public-1&q={}",
                "a".repeat(101)
            ),
            None,
            &[],
            None,
        )
        .await;
        assert_eq!(too_long.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let (stale, _) =
            call("comments.moderate", json!({"id": id, "status": "spam", "version": version}))
                .await;
        assert!(stale, "an old version is refused");
        let (failed, closed) = call(
            "comments.set_target_state",
            json!({"target_type": "content.entry", "target_id": "public-1", "state": "closed"}),
        )
        .await;
        assert!(!failed, "{closed}");
        assert_eq!(closed["data"]["state"], "closed");
        let (wrong, _) = call(
            "comments.set_target_state",
            json!({"target_type": "content.entry", "target_id": "public-1", "state": "gone"}),
        )
        .await;
        assert!(wrong);
        admin.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Đề bài giao diện B8: bình luận kèm tiêu đề và đường dẫn của đích (sổ đối tượng), danh sách đích
/// có số đếm và bộ lọc.
#[tokio::test]
async fn dich_kem_tieu_de_va_danh_sach_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let token = form_token(&app).await;
        let held = send(
            &app,
            "POST",
            "/comments/public/comments",
            None,
            &[],
            Some(comment(&token, "Ada", "ada@example.com", "Nice post")),
        )
        .await;
        assert_eq!(held.status_code(), StatusCode::CREATED, "{}", held.json());
        let id = held.json()["data"]["id"].as_str().unwrap().to_owned();

        let queue = send(&app, "GET", "/comments", Some("reader"), &[], None).await;
        assert_eq!(queue.status_code(), StatusCode::OK, "{}", queue.json());
        assert_eq!(queue.json()["data"][0]["target_title"], "Hello world");
        assert_eq!(queue.json()["data"][0]["target_url"], "/posts/public-1");
        let one = send(&app, "GET", &format!("/comments/{id}"), Some("reader"), &[], None).await;
        assert_eq!(one.json()["data"]["target_title"], "Hello world", "{}", one.json());

        let targets = send(&app, "GET", "/comments/targets", Some("reader"), &[], None).await;
        assert_eq!(targets.status_code(), StatusCode::OK, "{}", targets.json());
        let first = &targets.json()["data"][0];
        assert_eq!(
            (first["target_id"].as_str(), first["pending_count"].as_i64()),
            (Some("public-1"), Some(1))
        );
        assert_eq!(
            (first["title"].as_str(), first["url"].as_str()),
            (Some("Hello world"), Some("/posts/public-1"))
        );
        let count = |answer: TestResponse| answer.json()["data"].as_array().unwrap().len();
        assert_eq!(
            count(
                send(&app, "GET", "/comments/targets?pending=true", Some("reader"), &[], None)
                    .await
            ),
            1
        );
        assert_eq!(
            count(
                send(&app, "GET", "/comments/targets?pending=false", Some("reader"), &[], None)
                    .await
            ),
            0
        );
        assert_eq!(
            count(
                send(&app, "GET", "/comments/targets?state=closed", Some("reader"), &[], None)
                    .await
            ),
            0
        );

        let closed = send(
            &app,
            "PUT",
            "/comments/targets/content.entry/public-1",
            Some("admin"),
            &[],
            Some(json!({"state": "closed"})),
        )
        .await;
        assert_eq!(closed.status_code(), StatusCode::OK, "{}", closed.json());
        assert_eq!(
            count(
                send(&app, "GET", "/comments/targets?state=closed", Some("reader"), &[], None)
                    .await
            ),
            1
        );
        assert_eq!(
            count(
                send(
                    &app,
                    "GET",
                    "/comments/targets?state=open&target_type=content.entry",
                    Some("reader"),
                    &[],
                    None
                )
                .await
            ),
            0
        );
        let wrong =
            send(&app, "GET", "/comments/targets?state=maybe&pending=1", Some("reader"), &[], None)
                .await;
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(wrong.json()["errors"].as_array().unwrap().len(), 2, "{}", wrong.json());
        // Phần công khai không đổi hình dạng: không có `title`.
        let public =
            send(&app, "GET", "/comments/public/targets/content.entry/public-1", None, &[], None)
                .await;
        assert!(public.json()["data"].get("title").is_none(), "{}", public.json());
    })
    .await
    .unwrap();
}

/// Hai khách (một dùng chung database, một database riêng): bình luận, lệnh cấm, báo cáo của khách
/// A không lộ cho người của khách B qua bất kỳ `GET` hay tool MCP chỉ đọc nào. Token trong mail
/// xác minh của khách A mang khách của nó: gọi ở tên miền chính (không header) vẫn xác minh ở
/// khách A; ghép ID khách B với phần thô của nó là token sai (bước 33).
#[tokio::test]
async fn hai_khach_khong_ro_ri_token_mail_mang_khach() {
    TestDatabase::run(async |test| {
        let mailer = Arc::new(FakeMailer::default());
        let shared: Arc<dyn Mailer> = mailer.clone();
        let all = [
            "comments.post",
            "comments.read",
            "comments.moderate",
            "comments.manage",
            "comments.export",
        ];
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS", "0")
            .setting("AUTOXIDE_COMMENTS_VERIFY_URL", "https://www.example.com/verify?token={token}")
            .setting(
                "AUTOXIDE_COMMENTS_UNSUBSCRIBE_URL",
                "https://www.example.com/stop?token={token}",
            )
            .tenant("a")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &all)
            .user_in("b", "admin-b", 2, &all)
            .provide::<dyn Mailer>(shared)
            .module(TestContent)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let marker = "marker-comments-a";
        let in_a = [("autoxide-tenant", "a")];

        // Người của khách A bình luận (người kiểm duyệt: hiện ngay), báo cáo, cấm.
        let named = send(&app, "PUT", "/comments/profile", Some("admin-a"), &[], Some(json!({"display_name": "Ada"}))).await;
        assert_eq!(named.status_code(), StatusCode::OK, "{}", named.json());
        let body = json!({"target_type": "content.entry", "target_id": "public-1", "body": format!("Hello {marker}")});
        let posted = send(&app, "POST", "/comments/public/comments", Some("admin-a"), &[], Some(body)).await;
        assert_eq!(posted.status_code(), StatusCode::CREATED, "{}", posted.json());
        assert_eq!(posted.json()["data"]["status"], "published");
        let comment_id = posted.json()["data"]["id"].as_str().unwrap().to_owned();
        let report = json!({"reason": "abuse", "note": marker});
        let reported = send(&app, "POST", &format!("/comments/public/comments/{comment_id}/reports"), Some("admin-a"), &[], Some(report)).await;
        assert_eq!(reported.status_code(), StatusCode::OK, "{}", reported.json());
        let ban = json!({"kind": "email", "value": "bad@example.com", "reason": marker});
        let ban = send(&app, "POST", "/comments/bans", Some("admin-a"), &[], Some(ban)).await;
        assert_eq!(ban.status_code(), StatusCode::CREATED, "{}", ban.json());
        let ban_id = ban.json()["data"]["id"].as_str().unwrap().to_owned();

        // Khách vãng lai ở website của khách A, xin mail báo trả lời.
        let issued = send(&app, "GET", "/antispam/token?scope=comments:content.entry", None, &in_a, None).await;
        assert_eq!(issued.status_code(), StatusCode::OK, "{}", issued.json());
        let token = issued.json()["data"]["token"].as_str().unwrap().to_owned();
        let mut guest = comment(&token, "Guest", "guest@example.com", &format!("Question {marker}"));
        guest["notify_replies"] = json!(true);
        let held = send(&app, "POST", "/comments/public/comments", None, &in_a, Some(guest)).await;
        assert_eq!(held.status_code(), StatusCode::CREATED, "{}", held.json());
        let guest_id = held.json()["data"]["id"].as_str().unwrap().to_owned();
        let mail = mailer.sent().into_iter().find(|mail| mail.to == "guest@example.com").unwrap();
        let start = mail.text.find("token=").unwrap() + "token=".len();
        let link: String = mail.text[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        let id_of = async |slug: &str| app.tenant(slug).await.unwrap().id().as_uuid().simple();
        let (a_id, b_id) = (id_of("a").await, id_of("b").await);
        assert!(link.starts_with(&format!("t{a_id}.")), "{link}");
        let raw = link.rsplit('.').next().unwrap();
        let verify = async |token: String| {
            send(&app, "POST", "/comments/public/verify", None, &[], Some(json!({"token": token}))).await
        };
        let forged = verify(format!("t{b_id}.{raw}")).await;
        assert_eq!((forged.status_code(), forged.code().as_deref()), (StatusCode::BAD_REQUEST, Some("comments.link_invalid")));
        let verified = verify(link.clone()).await;
        assert_eq!(verified.status_code(), StatusCode::OK, "{}", verified.json());
        let one = send(&app, "GET", &format!("/comments/{guest_id}"), Some("admin-a"), &[], None).await;
        assert_eq!(one.json()["data"]["email_verified"], true, "{}", one.json());

        // Người của khách B không thấy gì của khách A.
        let missing = send(&app, "GET", &format!("/comments/{comment_id}"), Some("admin-b"), &[], None).await;
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND, "{}", missing.json());
        let seeded = [
            ("id", comment_id.clone()),
            ("id", guest_id),
            ("id", ban_id),
        ];
        let violations = autoxide_testkit::leak_check(&app, "admin-b", marker, &seeded).await.unwrap();
        assert_eq!(violations, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Bước 51 P2: bình luận chờ duyệt hiện trong hộp việc của người duyệt (`comments.pending`) và tự
/// hết khi đã duyệt.
#[tokio::test]
async fn binh_luan_cho_duyet_vao_hop_viec() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let token = form_token(&app).await;
        let held = send(
            &app,
            "POST",
            "/comments/public/comments",
            None,
            &[],
            Some(comment(&token, "Ada", "ada@example.com", "Hay quá")),
        )
        .await;
        assert_eq!(held.status_code(), StatusCode::CREATED, "{}", held.json());
        let id = held.json()["data"]["id"].as_str().unwrap().to_owned();

        let work = app.get("/api/v1/kernel/work").token("admin").send().await.unwrap().json();
        let items = work["data"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{work}");
        assert_eq!(items[0]["key"], format!("comments.pending:{id}"));
        assert_eq!(items[0]["title"], "Approve or reject the comment of Ada");
        // Trần của nguồn do testkit đặt rộng (`AUTOXIDE_SOURCE_TIMEOUT_MS`): đọc một lần là đủ.
        let counts =
            app.get("/api/v1/kernel/work/counts").token("admin").send().await.unwrap().json();
        assert_eq!(counts["data"]["counts"]["comments.pending"], 1, "{counts}");
        let reader = app.get("/api/v1/kernel/work").token("reader").send().await.unwrap().json();
        assert_eq!(reader["data"]["items"], json!([]), "chỉ người duyệt được thấy");

        let read = send(&app, "GET", &format!("/comments/{id}"), Some("admin"), &[], None).await;
        let etag = read.header("etag").to_owned();
        let approved = send(
            &app,
            "PATCH",
            &format!("/comments/{id}"),
            Some("admin"),
            &[("if-match", &etag)],
            Some(json!({"status": "published"})),
        )
        .await;
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());
        let work = app.get("/api/v1/kernel/work").token("admin").send().await.unwrap().json();
        assert_eq!(work["data"]["items"], json!([]), "duyệt rồi thì việc tự hết");
    })
    .await
    .unwrap();
}
