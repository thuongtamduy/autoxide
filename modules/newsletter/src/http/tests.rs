//! Test qua HTTP (router thật của kernel, cùng module `antispam` và job worker thật) và MCP
//! (client thật): đăng ký công khai trả lời giống hệt, xác nhận bằng `POST`, gửi chiến dịch cần
//! `If-Match` và `newsletter.send`, huỷ một chạm bằng thân form-urlencoded, trang lựa chọn, xuất /
//! xoá theo email, tool MCP. Gate chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::unstable::mail::Mailer;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, tool};
use serde_json::{Value, json};

use crate::testing::FakeMailer;

struct App {
    http: TestApp,
    mailer: Arc<FakeMailer>,
}

impl App {
    /// Chạy các job tới hạn tới khi hết (như worker của chương trình).
    async fn work(&self) {
        let worker = self.http.modules().worker(4).unwrap();
        for _ in 0..20 {
            if worker.run_once().await.unwrap() == 0 {
                break;
            }
        }
    }
}

/// Token → permission: `admin` mọi quyền; `reader` chỉ đọc; `writer` đọc và soạn; `website` chỉ
/// `newsletter.subscribe` (máy chủ của website gọi đăng ký bằng API key); `member` không quyền
/// nào (tài khoản tự đăng ký). Bên gửi mail là bản giả, thay cho module `mail`.
async fn app(test: &TestDatabase) -> App {
    let mailer = Arc::new(FakeMailer::default());
    let shared: Arc<dyn Mailer> = mailer.clone();
    let http = TestApp::builder(test)
        // Không chờ 3 giây giữa lấy token và gửi.
        .setting("AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS", "0")
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
        .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
        .setting("AUTOXIDE_NEWSLETTER_CONFIRM_URL", "https://www.example.com/confirm?token={token}")
        .setting(
            "AUTOXIDE_NEWSLETTER_PREFERENCES_URL",
            "https://www.example.com/prefs?token={token}",
        )
        .setting("AUTOXIDE_NEWSLETTER_POSTAL_ADDRESS", "Example Ltd, Hanoi")
        .user(
            "admin",
            1,
            &[
                "newsletter.read",
                "newsletter.manage",
                "newsletter.send",
                "newsletter.export",
                "newsletter.read_personal",
            ],
        )
        .user("reader", 2, &["newsletter.read"])
        .user("writer", 3, &["newsletter.read", "newsletter.manage", "newsletter.read_personal"])
        .user("website", 4, &["newsletter.subscribe"])
        .user("member", 5, &[])
        // AI agent (API key loại `agent`) của người dùng 3.
        .principal(
            "robot",
            autoxide_kernel::access::Principal::new(
                uuid::Uuid::from_u128(3),
                [
                    "newsletter.read".to_owned(),
                    "newsletter.manage".to_owned(),
                    "newsletter.send".to_owned(),
                    "newsletter.read_personal".to_owned(),
                ],
            )
            .via_api_key(uuid::Uuid::from_u128(30))
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent),
        )
        .provide::<dyn Mailer>(shared)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    App { http, mailer }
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
    http: &TestApp,
    method: &str,
    uri: &str,
    who: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> TestResponse {
    let content_type = body.as_ref().map(|_| "application/json");
    let body = body.map(|body| body.to_string());
    raw(http, method, uri, who, headers, content_type, body).await
}

async fn raw(
    http: &TestApp,
    method: &str,
    uri: &str,
    who: Option<&str>,
    headers: &[(&str, &str)],
    content_type: Option<&str>,
    body: Option<String>,
) -> TestResponse {
    let method = Method::from_name(method).unwrap();
    let mut request = http.request(method, &format!("/api/v1{uri}"));
    if let Some(who) = who {
        request = request.token(who);
    }
    if let Some(content_type) = content_type {
        request = request.header("content-type", content_type);
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some(body) = body {
        request = request.bytes(body);
    }
    request.send().await.unwrap()
}

async fn form_token(http: &TestApp) -> String {
    let issued =
        send(http, "GET", "/antispam/token?scope=newsletter:subscribe", None, &[], None).await;
    assert_eq!(issued.status_code(), StatusCode::OK, "{}", issued.json());
    issued.json()["data"]["token"].as_str().unwrap().to_owned()
}

fn list_body() -> Value {
    json!({
        "key": "weekly",
        "name": {"en": "Weekly news", "vi": "Tin hằng tuần"},
        "description": {"en": "Every Monday."},
        "public": true
    })
}

/// Token trong `…token=<token>`.
fn token_in(text: &str) -> String {
    let start = text.find("token=").unwrap() + "token=".len();
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect()
}

/// Vòng đời qua HTTP: danh sách, đăng ký công khai (câu trả lời giống hệt), xác nhận bằng `POST`,
/// chiến dịch (`If-Match`, `newsletter.send`), worker gửi, huỷ một chạm form-urlencoded, trang
/// lựa chọn, xuất / xoá theo email.
#[tokio::test]
async fn vong_doi_qua_http() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let http = &app.http;
        let created = send(http, "POST", "/newsletter/lists", Some("admin"), &[], Some(list_body())).await;
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.json());
        let list_id = created.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created.header("location"), format!("/api/v1/newsletter/lists/{list_id}"));
        let taken = send(http, "POST", "/newsletter/lists", Some("admin"), &[], Some(list_body())).await;
        assert_eq!((taken.status_code(), taken.code().as_deref()), (StatusCode::CONFLICT, Some("newsletter.list_key_taken")));
        assert_eq!(send(http, "POST", "/newsletter/lists", Some("reader"), &[], Some(list_body())).await.status_code(), StatusCode::FORBIDDEN);
        let public = send(http, "GET", "/newsletter/public/lists?locale=vi", None, &[], None).await;
        assert_eq!(public.json()["data"]["token_scope"], "newsletter:subscribe");
        assert_eq!(public.json()["data"]["lists"][0]["name"], "Tin hằng tuần");

        // Đăng ký: mới, lặp lại, dính bẫy — cùng mã, cùng thân.
        let body = |token: String, email: &str| json!({"email": email, "lists": ["weekly"], "locale": "vi", "consent_text": "Gửi tôi bản tin.", "form_token": token});
        let first = send(http, "POST", "/newsletter/public/subscribe", None, &[], Some(body(form_token(http).await, "ada@example.com"))).await;
        assert_eq!(first.status_code(), StatusCode::ACCEPTED, "{}", first.json());
        let again = send(http, "POST", "/newsletter/public/subscribe", None, &[], Some(body(form_token(http).await, "ada@example.com"))).await;
        let mut trapped = body(form_token(http).await, "bot@example.com");
        trapped["trap"] = json!("x");
        let trapped = send(http, "POST", "/newsletter/public/subscribe", None, &[], Some(trapped)).await;
        for other in [&again, &trapped] {
            assert_eq!((other.status_code(), other.body()), (first.status_code(), first.body()));
        }
        let missing = send(http, "POST", "/newsletter/public/subscribe", None, &[], Some(json!({"email": "c@example.com", "lists": ["weekly"]}))).await;
        assert_eq!((missing.status_code(), missing.code().as_deref()), (StatusCode::BAD_REQUEST, Some("antispam.token_missing")));
        let unknown = send(http, "POST", "/newsletter/public/subscribe", None, &[], Some(json!({"email": "c@example.com", "lists": ["nope"], "form_token": form_token(http).await}))).await;
        assert_eq!((unknown.status_code(), unknown.json()["errors"][0]["field"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("lists[0]")));
        // Website gọi bằng API key: không cần token.
        let by_website = send(http, "POST", "/newsletter/public/subscribe", Some("website"), &[], Some(json!({"email": "web@example.com", "lists": ["weekly"]}))).await;
        assert_eq!(by_website.status_code(), StatusCode::ACCEPTED);
        // Đăng nhập mà không có `newsletter.subscribe`: như người lạ, thiếu token thì bị từ chối.
        let by_member = send(http, "POST", "/newsletter/public/subscribe", Some("member"), &[], Some(json!({"email": "member@example.com", "lists": ["weekly"]}))).await;
        assert_eq!((by_member.status_code(), by_member.code().as_deref()), (StatusCode::BAD_REQUEST, Some("antispam.token_missing")));

        // Worker lưu các yêu cầu và gửi mail xác nhận.
        assert!(app.mailer.to("ada@example.com").is_empty());
        app.work().await;

        // Xác nhận: trang của website gọi `POST`.
        let mails = app.mailer.to("ada@example.com");
        assert_eq!(mails.len(), 2);
        let confirm = json!({"token": token_in(&mails[1].text)});
        let confirmed = send(http, "POST", "/newsletter/public/confirm", None, &[], Some(confirm.clone())).await;
        assert_eq!(confirmed.status_code(), StatusCode::OK, "{}", confirmed.json());
        assert_eq!(confirmed.json()["data"]["lists"][0]["key"], "weekly");
        let reused = send(http, "POST", "/newsletter/public/confirm", None, &[], Some(confirm)).await;
        assert_eq!((reused.status_code(), reused.code().as_deref()), (StatusCode::BAD_REQUEST, Some("newsletter.confirmation_invalid")));

        // Chiến dịch: người soạn tạo được nhưng không gửi được; gửi cần `If-Match`.
        let draft = json!({"list_id": list_id, "subject": "Hello", "body_text": "News of the week."});
        let campaign = send(http, "POST", "/newsletter/campaigns", Some("writer"), &[], Some(draft.clone())).await;
        assert_eq!(campaign.status_code(), StatusCode::CREATED, "{}", campaign.json());
        assert_eq!(send(http, "POST", "/newsletter/campaigns", Some("reader"), &[], Some(draft)).await.status_code(), StatusCode::FORBIDDEN);
        let id = campaign.json()["data"]["id"].as_str().unwrap().to_owned();
        let read = send(http, "GET", &format!("/newsletter/campaigns/{id}"), Some("reader"), &[], None).await;
        let etag = read.header("etag").to_owned();
        let all = send(http, "GET", "/newsletter/campaigns", Some("reader"), &[], None).await;
        assert_eq!((all.status_code(), all.json()["data"][0]["id"].as_str()), (StatusCode::OK, Some(id.as_str())), "{}", all.json());
        let path = format!("/newsletter/campaigns/{id}/send");
        assert_eq!(send(http, "POST", &path, Some("admin"), &[], None).await.status_code(), StatusCode::PRECONDITION_REQUIRED);
        assert_eq!(send(http, "POST", &path, Some("writer"), &[("if-match", &etag)], None).await.status_code(), StatusCode::FORBIDDEN);
        let edit = send(http, "PATCH", &format!("/newsletter/campaigns/{id}"), Some("writer"), &[("if-match", &etag)], Some(json!({"subject": "Hello again"}))).await;
        assert_eq!(edit.status_code(), StatusCode::OK, "{}", edit.json());
        assert_eq!(send(http, "POST", &path, Some("admin"), &[("if-match", &etag)], None).await.status_code(), StatusCode::PRECONDITION_FAILED);
        let fresh = edit.header("etag").to_owned();
        // Xem trước: thư đúng như khi gửi, kèm chân thư (đề bài giao diện B7).
        let preview = send(http, "GET", &format!("/newsletter/campaigns/{id}/preview"), Some("reader"), &[], None).await;
        assert_eq!(preview.status_code(), StatusCode::OK, "{}", preview.json());
        assert_eq!(preview.json()["data"]["subject"], "Hello again");
        let text = preview.json()["data"]["body_text"].as_str().unwrap().to_owned();
        assert!(text.starts_with("News of the week.") && text.contains("Example Ltd, Hanoi"), "{text}");
        assert!(preview.json()["data"]["body_html"].is_null());
        let settings = send(http, "GET", "/newsletter/settings", Some("reader"), &[], None).await;
        assert_eq!(settings.status_code(), StatusCode::OK, "{}", settings.json());
        assert_eq!(settings.json()["data"]["advertising_label"], "[QC]");
        assert_eq!(settings.json()["data"]["postal_address"], "Example Ltd, Hanoi");
        assert_eq!(settings.json()["data"]["missing"], json!([]));
        assert_eq!(send(http, "GET", "/newsletter/settings", Some("member"), &[], None).await.status_code(), StatusCode::FORBIDDEN);
        let started = send(http, "POST", &path, Some("admin"), &[("if-match", &fresh)], None).await;
        assert_eq!((started.status_code(), started.json()["data"]["status"].as_str()), (StatusCode::OK, Some("sending")), "{}", started.json());
        app.work().await;
        let mail = app.mailer.to("ada@example.com").pop().unwrap();
        assert_eq!(mail.subject, "Hello again");
        let header = mail.headers.iter().find(|(name, _)| name == "List-Unsubscribe").unwrap().1.clone();
        let progress = send(http, "GET", &format!("/newsletter/campaigns/{id}"), Some("reader"), &[], None).await;
        assert_eq!(progress.json()["data"]["progress"]["sent"], 1, "{}", progress.json());

        // Trang lựa chọn, rồi huỷ một chạm như ứng dụng mail (thân form-urlencoded).
        let token = token_in(&header);
        let prefs = send(http, "GET", &format!("/newsletter/public/preferences?token={token}"), None, &[], None).await;
        assert_eq!((prefs.status_code(), prefs.json()["data"]["lists"][0]["subscribed"].as_bool()), (StatusCode::OK, Some(true)), "{}", prefs.json());
        let one_click = raw(http, "POST", &format!("/newsletter/public/unsubscribe?token={token}"), None, &[], Some("application/x-www-form-urlencoded"), Some("List-Unsubscribe=One-Click".to_owned())).await;
        assert_eq!(one_click.status_code(), StatusCode::OK, "{}", String::from_utf8_lossy(one_click.body()));
        let unknown = raw(http, "POST", "/newsletter/public/unsubscribe?token=nope", None, &[], Some("application/x-www-form-urlencoded"), Some("List-Unsubscribe=One-Click".to_owned())).await;
        assert_eq!((unknown.status_code(), unknown.body()), (one_click.status_code(), one_click.body()));
        let left = send(http, "GET", &format!("/newsletter/subscribers?list_id={list_id}&status=unsubscribed"), Some("reader"), &[], None).await;
        // Thiếu `newsletter.read_personal`: email đã che (bước 54 P8).
        assert_eq!(left.json()["data"][0]["email"], "a•••@example.com", "{}", left.json());
        // Số huỷ đăng ký của chiến dịch: huỷ bằng link của chính thư.
        let progress = send(http, "GET", &format!("/newsletter/campaigns/{id}"), Some("reader"), &[], None).await;
        assert_eq!(progress.json()["data"]["progress"]["unsubscribed"], 1, "{}", progress.json());
        assert_eq!(progress.json()["data"]["progress"]["bounced"], 0);
        // Lọc người bị chặn.
        let blocked = send(http, "GET", "/newsletter/subscribers?blocked=true", Some("reader"), &[], None).await;
        assert_eq!(blocked.json()["data"], json!([]), "{}", blocked.json());
        let active = send(http, "GET", "/newsletter/subscribers?blocked=false", Some("reader"), &[], None).await;
        assert_eq!(active.json()["data"].as_array().unwrap().len(), 2, "{}", active.json());
        assert_eq!(send(http, "GET", "/newsletter/subscribers?blocked=maybe", Some("reader"), &[], None).await.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let back = send(http, "PUT", &format!("/newsletter/public/preferences?token={token}"), None, &[], Some(json!({"lists": [{"key": "weekly", "subscribed": true}]}))).await;
        assert_eq!(back.json()["data"]["lists"][0]["status"], "confirmed", "{}", back.json());
        assert_eq!(send(http, "GET", "/newsletter/public/preferences?token=nope", None, &[], None).await.status_code(), StatusCode::NOT_FOUND);

        // Danh sách: sửa cần `If-Match`.
        assert_eq!(send(http, "PATCH", &format!("/newsletter/lists/{list_id}"), Some("admin"), &[], Some(json!({"public": false}))).await.status_code(), StatusCode::PRECONDITION_REQUIRED);

        // Bounce, danh sách chặn, xuất / xoá theo email.
        let bounce = send(http, "POST", "/newsletter/bounces", Some("admin"), &[], Some(json!({"email": "web@example.com", "type": "complaint"}))).await;
        assert_eq!(bounce.json()["data"]["suppressed"], true, "{}", bounce.json());
        let suppressions = send(http, "GET", "/newsletter/suppressions", Some("reader"), &[], None).await;
        assert_eq!(suppressions.json()["data"][0]["reason"], "complaint");
        let data = send(http, "GET", "/newsletter/data?email=ADA@example.com", Some("admin"), &[], None).await;
        assert_eq!(data.status_code(), StatusCode::OK, "{}", data.json());
        assert_eq!(data.json()["data"]["deliveries"].as_array().unwrap().len(), 1);
        assert_eq!(send(http, "GET", "/newsletter/data?email=ada@example.com", Some("reader"), &[], None).await.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(send(http, "GET", "/newsletter/data", Some("admin"), &[], None).await.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let erased = send(http, "DELETE", "/newsletter/data?email=ada@example.com", Some("admin"), &[], None).await;
        assert_eq!(erased.json()["data"]["deleted"], true);
        let after = send(http, "GET", "/newsletter/data?email=ada@example.com", Some("admin"), &[], None).await;
        assert_eq!(after.json()["data"]["subscriber"], Value::Null);
    })
    .await
    .unwrap();
}

/// Tool MCP qua client thật: người chỉ đọc chỉ thấy tool đọc; người soạn tạo được chiến dịch
/// nháp nhưng không gửi được; gửi cần `version` đúng.
#[tokio::test]
async fn tool_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created =
            send(&app.http, "POST", "/newsletter/lists", Some("admin"), &[], Some(list_body()))
                .await;
        let list_id = created.json()["data"]["id"].clone();
        let client = async |who: &str| app.http.mcp(who).await.unwrap();
        let names = async |who: &str| {
            let connected = client(who).await;
            let mut names: Vec<String> = connected
                .list_all_tools()
                .await
                .unwrap()
                .into_iter()
                .map(|tool| tool.name.to_string())
                .collect();
            names.sort();
            connected.cancel().await.unwrap();
            names
        };
        assert_eq!(
            names("reader").await,
            [
                "kernel.current_tenant",
                "kernel.decide_approval",
                "kernel.list_approvals",
                "kernel.list_custom_fields",
                "kernel.navigation",
                "newsletter.find_subscribers",
                "newsletter.get_campaign",
                "newsletter.list_lists"
            ]
        );
        assert_eq!(
            names("writer").await.len(),
            9,
            "with `kernel.current_tenant` and `kernel.navigation`"
        );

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
        let (failed, lists) = call("newsletter.list_lists", json!({})).await;
        assert!(!failed, "{lists}");
        assert_eq!(lists["data"][0]["key"], "weekly");
        let (failed, draft) = call(
            "newsletter.create_campaign",
            json!({"list_id": list_id, "subject": "Hi", "body_text": "Hello"}),
        )
        .await;
        assert!(!failed, "{draft}");
        let id = draft["data"]["id"].clone();
        let version = draft["data"]["version"].as_str().unwrap().to_owned();
        let (missing, _) = call("newsletter.send_campaign", json!({"id": id})).await;
        assert!(missing, "`version` is required");
        let (stale, _) =
            call("newsletter.send_campaign", json!({"id": id, "version": "\"1\""})).await;
        assert!(stale, "an old version is refused");
        let (failed, sent) =
            call("newsletter.send_campaign", json!({"id": id, "version": version})).await;
        assert!(!failed, "{sent}");
        assert_eq!(sent["data"]["status"], "sending");
        let (_, progress) = call("newsletter.get_campaign", json!({"id": id})).await;
        assert_eq!(progress["data"]["status"], "sending");
        let (_, found) = call("newsletter.find_subscribers", json!({"email": "nobody"})).await;
        assert_eq!(found["data"], json!([]));
        admin.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Hai khách (một dùng chung database, một database riêng) cùng `key` danh sách: endpoint công
/// khai làm việc với đúng khách theo header `autoxide-tenant`; token xác nhận và token huỷ đăng ký
/// của khách A không dùng được ở khách B; người của khách B không thấy danh sách, người đăng ký,
/// chiến dịch hay danh sách chặn của A qua bất kỳ `GET` hay tool MCP chỉ đọc nào.
#[tokio::test]
async fn hai_khach_cung_key_danh_sach_khong_ro_ri() {
    TestDatabase::run(async |test| {
        let mailer = Arc::new(FakeMailer::default());
        let shared: Arc<dyn Mailer> = mailer.clone();
        let all = [
            "newsletter.read",
            "newsletter.manage",
            "newsletter.send",
            "newsletter.export",
            "newsletter.read_personal",
        ];
        let http = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
            .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
            .setting(
                "AUTOXIDE_NEWSLETTER_CONFIRM_URL",
                "https://www.example.com/confirm?token={token}",
            )
            .setting(
                "AUTOXIDE_NEWSLETTER_PREFERENCES_URL",
                "https://www.example.com/prefs?token={token}",
            )
            .tenant("a")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &all)
            .user_in("a", "website-a", 2, &["newsletter.subscribe"])
            .user_in("b", "admin-b", 3, &all)
            .user_in("b", "website-b", 4, &["newsletter.subscribe"])
            .provide::<dyn Mailer>(shared)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let app = App { http, mailer };
        let http = &app.http;
        let marker = "marker-newsletter-a";
        let mut lists = Vec::new();
        for (who, name) in [("admin-a", marker), ("admin-b", "List B")] {
            let body = json!({"key": "weekly", "name": {"en": name}, "public": true});
            let created = send(http, "POST", "/newsletter/lists", Some(who), &[], Some(body)).await;
            assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.json());
            lists.push(created.json()["data"]["id"].as_str().unwrap().to_owned());
        }
        for (slug, name) in [("a", marker), ("b", "List B")] {
            let public = send(
                http,
                "GET",
                "/newsletter/public/lists",
                None,
                &[("autoxide-tenant", slug)],
                None,
            )
            .await;
            assert_eq!(public.status_code(), StatusCode::OK, "{}", public.json());
            assert_eq!(public.json()["data"]["lists"][0]["name"], name);
        }

        // Đăng ký ở khách A và khách B (máy chủ website của từng khách).
        let id_of = async |slug: &str| http.tenant(slug).await.unwrap().id().as_uuid().simple();
        let (a_id, b_id) = (id_of("a").await, id_of("b").await);
        let email = format!("{marker}@example.com");
        let reader_b = "reader-b@example.com";
        for (who, address) in [("website-a", email.as_str()), ("website-b", reader_b)] {
            let body = json!({"email": address, "lists": ["weekly"]});
            let queued =
                send(http, "POST", "/newsletter/public/subscribe", Some(who), &[], Some(body))
                    .await;
            assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
        }
        app.work().await;
        let a_confirm = token_in(&app.mailer.to(&email)[0].text);
        let b_confirm = token_in(&app.mailer.to(reader_b)[0].text);
        assert!(a_confirm.starts_with(&format!("t{a_id}.")), "{a_confirm}");
        assert!(b_confirm.starts_with(&format!("t{b_id}.")), "{b_confirm}");

        // Tên miền chính, không header: token mang khách của nó. Ghép ID khách B với phần thô
        // của token khách A, hay ID khách không tồn tại: token sai.
        let confirm = async |token: String| {
            let body = json!({"token": token});
            send(http, "POST", "/newsletter/public/confirm", None, &[], Some(body)).await
        };
        let raw = |token: &str| token.rsplit('.').next().unwrap().to_owned();
        for forged in [
            format!("t{b_id}.{}", raw(&a_confirm)),
            format!("t{}.{}", uuid::Uuid::now_v7().simple(), raw(&a_confirm)),
        ] {
            let refused = confirm(forged).await;
            assert_eq!(refused.status_code(), StatusCode::BAD_REQUEST, "{}", refused.json());
            assert_eq!(refused.code().as_deref(), Some("newsletter.confirmation_invalid"));
        }
        for token in [a_confirm, b_confirm] {
            let confirmed = confirm(token).await;
            assert_eq!(confirmed.status_code(), StatusCode::OK, "{}", confirmed.json());
        }
        let confirmed_b = send(
            http,
            "GET",
            "/newsletter/subscribers?status=confirmed",
            Some("admin-b"),
            &[],
            None,
        )
        .await;
        assert_eq!(confirmed_b.json()["data"][0]["email"], reader_b, "{}", confirmed_b.json());

        // Chiến dịch của A gửi tới người đăng ký của A.
        let draft = json!({"list_id": lists[0], "subject": marker, "body_text": marker});
        let campaign =
            send(http, "POST", "/newsletter/campaigns", Some("admin-a"), &[], Some(draft)).await;
        assert_eq!(campaign.status_code(), StatusCode::CREATED, "{}", campaign.json());
        let campaign_id = campaign.json()["data"]["id"].as_str().unwrap().to_owned();
        let read = send(
            http,
            "GET",
            &format!("/newsletter/campaigns/{campaign_id}"),
            Some("admin-a"),
            &[],
            None,
        )
        .await;
        let etag = read.header("etag").to_owned();
        let path = format!("/newsletter/campaigns/{campaign_id}/send");
        let started =
            send(http, "POST", &path, Some("admin-a"), &[("if-match", &etag)], None).await;
        assert_eq!(started.status_code(), StatusCode::OK, "{}", started.json());
        app.work().await;
        let mail = app.mailer.to(&email).pop().unwrap();
        let header =
            mail.headers.iter().find(|(name, _)| name == "List-Unsubscribe").unwrap().1.clone();
        let token = token_in(&header);
        assert!(token.starts_with(&format!("t{a_id}.")), "{token}");
        let forged = format!("t{b_id}.{}", raw(&token));
        let prefs = |token: &str| format!("/newsletter/public/preferences?token={token}");
        let refused = send(http, "GET", &prefs(&forged), None, &[], None).await;
        assert_eq!(refused.status_code(), StatusCode::NOT_FOUND, "{}", refused.json());
        let mine = send(http, "GET", &prefs(&token), None, &[], None).await;
        assert_eq!(mine.status_code(), StatusCode::OK, "{}", mine.json());
        // Huỷ một chạm ở tên miền chính như ứng dụng mail: huỷ thật ở khách A.
        let one_click = |token: &str| format!("/newsletter/public/unsubscribe?token={token}");
        let form = Some("application/x-www-form-urlencoded");
        let body = || Some("List-Unsubscribe=One-Click".to_owned());
        raw_send(http, &one_click(&forged), form, body()).await;
        let still = send(
            http,
            "GET",
            "/newsletter/subscribers?status=unsubscribed",
            Some("admin-a"),
            &[],
            None,
        )
        .await;
        assert_eq!(still.json()["data"], json!([]), "{}", still.json());
        let done = raw_send(http, &one_click(&token), form, body()).await;
        assert_eq!(done.status_code(), StatusCode::OK);
        let left = send(
            http,
            "GET",
            "/newsletter/subscribers?status=unsubscribed",
            Some("admin-a"),
            &[],
            None,
        )
        .await;
        assert_eq!(left.json()["data"][0]["email"], email.as_str(), "{}", left.json());

        let blocked = json!({"email": format!("blocked-{marker}@example.com"), "note": marker});
        let suppression =
            send(http, "POST", "/newsletter/suppressions", Some("admin-a"), &[], Some(blocked))
                .await;
        assert_eq!(suppression.status_code(), StatusCode::CREATED, "{}", suppression.json());
        let suppression_id = suppression.json()["data"]["id"].as_str().unwrap().to_owned();
        let found = send(http, "GET", "/newsletter/subscribers", Some("admin-a"), &[], None).await;
        let subscriber_id = found.json()["data"][0]["id"].as_str().unwrap().to_owned();

        let seeded = [
            ("id", lists[0].clone()),
            ("list_id", lists[0].clone()),
            ("id", subscriber_id),
            ("id", campaign_id),
            ("id", suppression_id),
        ];
        let violations =
            autoxide_testkit::leak_check(http, "admin-b", marker, &seeded).await.unwrap();
        assert_eq!(violations, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// `POST` không đăng nhập, không header khách (như ứng dụng mail gọi tên miền chính).
async fn raw_send(
    http: &TestApp,
    uri: &str,
    content_type: Option<&str>,
    body: Option<String>,
) -> TestResponse {
    let answer = raw(http, "POST", uri, None, &[], content_type, body).await;
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", String::from_utf8_lossy(answer.body()));
    answer
}

/// Đề bài giao diện W-058: sắp người đăng ký theo email (theo byte, như nhau trên hai database) và
/// theo trạng thái, đi tiếp bằng `next_cursor` giữ đúng thứ tự.
#[tokio::test]
async fn sap_nguoi_dang_ky_theo_email_va_trang_thai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let http = &app.http;
        let list =
            send(http, "POST", "/newsletter/lists", Some("admin"), &[], Some(list_body())).await;
        let list_id = list.json()["data"]["id"].as_str().unwrap().to_owned();
        let people = ["b.c@example.com", "a_z@example.com", "a.b@example.com", "ab@example.com"];
        let body = json!({
            "subscribers": people.iter().map(|email| json!({"email": email})).collect::<Vec<_>>(),
            "list_ids": [list_id],
            "consent_source": "test"
        });
        let imported =
            send(http, "POST", "/newsletter/subscribers/import", Some("admin"), &[], Some(body))
                .await;
        assert!(imported.status_code().is_success(), "{}", imported.json());

        // Sắp hay lọc theo email làm lộ email: người thiếu `newsletter.read_personal` bị từ chối trước khi truy vấn.
        let refused =
            send(http, "GET", "/newsletter/subscribers?sort=email", Some("reader"), &[], None)
                .await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.json());
        let refused =
            send(http, "GET", "/newsletter/subscribers?email=ada", Some("reader"), &[], None).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.json());
        let mut seen = Vec::new();
        let mut uri = "/newsletter/subscribers?sort=email&order=asc&limit=3".to_owned();
        loop {
            let page = send(http, "GET", &uri, Some("writer"), &[], None).await;
            assert_eq!(page.status_code(), StatusCode::OK, "{}", page.json());
            let json = page.json();
            seen.extend(
                json["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["email"].as_str().unwrap().to_owned()),
            );
            match json["pagination"]["next_cursor"].as_str() {
                Some(next) => {
                    uri = format!(
                        "/newsletter/subscribers?sort=email&order=asc&limit=3&cursor={next}"
                    )
                }
                None => break,
            }
        }
        // Theo byte: `.` (0x2E) < `_` (0x5F) < `b` (0x62) — locale của Postgres sẽ bỏ qua dấu.
        assert_eq!(
            seen,
            ["a.b@example.com", "a_z@example.com", "ab@example.com", "b.c@example.com"]
        );
        let desc = send(
            http,
            "GET",
            "/newsletter/subscribers?sort=email&order=desc&limit=1",
            Some("writer"),
            &[],
            None,
        )
        .await;
        assert_eq!(desc.json()["data"][0]["email"], "b.c@example.com");
        let by_status =
            send(http, "GET", "/newsletter/subscribers?sort=status", Some("reader"), &[], None)
                .await;
        assert_eq!(by_status.status_code(), StatusCode::OK);
        let bad =
            send(http, "GET", "/newsletter/subscribers?sort=name", Some("reader"), &[], None).await;
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Thao tác hàng loạt (bước 51 P8): chặn nhiều người đăng ký qua `POST /kernel/bulk/…`; chặn lại
/// người đã bị chặn thì bỏ qua; thiếu `newsletter.manage` là 403.
#[tokio::test]
async fn chan_hang_loat_nguoi_dang_ky() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let http = &app.http;
        let list =
            send(http, "POST", "/newsletter/lists", Some("admin"), &[], Some(list_body())).await;
        assert_eq!(list.status_code(), StatusCode::CREATED, "{}", list.json());
        for email in ["a@example.com", "b@example.com"] {
            let added = send(
                http,
                "POST",
                "/newsletter/public/subscribe",
                Some("website"),
                &[],
                Some(json!({"email": email, "lists": ["weekly"]})),
            )
            .await;
            assert_eq!(added.status_code(), StatusCode::ACCEPTED, "{}", added.json());
        }
        app.work().await;
        let listed = send(http, "GET", "/newsletter/subscribers", Some("reader"), &[], None).await;
        let ids: Vec<String> = listed.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids.len(), 2, "{}", listed.json());
        let path = "/kernel/bulk/newsletter.list_newsletter_subscribers/block";
        let denied = send(
            http,
            "POST",
            path,
            Some("reader"),
            &[("idempotency-key", &uuid::Uuid::now_v7().to_string())],
            Some(json!({"ids": ids})),
        )
        .await;
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        for _ in 0..2 {
            let queued = send(
                http,
                "POST",
                path,
                Some("writer"),
                &[("idempotency-key", &uuid::Uuid::now_v7().to_string())],
                Some(json!({"ids": ids})),
            )
            .await;
            assert_eq!(queued.status_code(), StatusCode::CREATED, "{}", queued.json());
            app.work().await;
        }
        let blocked =
            send(http, "GET", "/newsletter/subscribers?blocked=true", Some("reader"), &[], None)
                .await;
        assert_eq!(blocked.json()["data"].as_array().unwrap().len(), 2, "{}", blocked.json());
        let jobs =
            send(http, "GET", "/kernel/jobs?kind=kernel.bulk", Some("writer"), &[], None).await;
        assert_eq!(
            jobs.json()["data"][0]["result"]["skipped"],
            2,
            "lần hai không làm lại: {}",
            jobs.json()
        );
    })
    .await
    .unwrap();
}

/// Agent không đi vòng qua bulk hay hẹn giờ: xoá hàng loạt bị từ chối (xem thử thì
/// được, chặn hàng loạt thì được); xoá lẻ và hẹn giờ gửi chờ người duyệt (202).
#[tokio::test]
async fn agent_khong_xoa_hang_loat_va_hen_gio_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let http = &app.http;
        let list =
            send(http, "POST", "/newsletter/lists", Some("admin"), &[], Some(list_body())).await;
        assert_eq!(list.status_code(), StatusCode::CREATED, "{}", list.json());
        let added = send(
            http,
            "POST",
            "/newsletter/public/subscribe",
            Some("website"),
            &[],
            Some(json!({"email": "a@example.com", "lists": ["weekly"]})),
        )
        .await;
        assert_eq!(added.status_code(), StatusCode::ACCEPTED, "{}", added.json());
        app.work().await;
        let listed = send(http, "GET", "/newsletter/subscribers", Some("reader"), &[], None).await;
        let id = listed.json()["data"][0]["id"].as_str().unwrap().to_owned();
        let key = || uuid::Uuid::now_v7().to_string();
        let delete = "/kernel/bulk/newsletter.list_newsletter_subscribers/delete";
        let refused = send(
            http,
            "POST",
            delete,
            Some("robot"),
            &[("idempotency-key", &key())],
            Some(json!({"ids": [id]})),
        )
        .await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(refused.code().as_deref(), Some("kernel.bulk_requires_person"));
        let preview = send(
            http,
            "POST",
            delete,
            Some("robot"),
            &[],
            Some(json!({"ids": [id], "dry_run": true})),
        )
        .await;
        assert_eq!(preview.status_code(), StatusCode::OK, "{}", preview.json());
        let block = "/kernel/bulk/newsletter.list_newsletter_subscribers/block";
        let blocked = send(
            http,
            "POST",
            block,
            Some("robot"),
            &[("idempotency-key", &key())],
            Some(json!({"ids": [id]})),
        )
        .await;
        assert_eq!(blocked.status_code(), StatusCode::CREATED, "{}", blocked.json());
        let one = send(
            http,
            "DELETE",
            &format!("/newsletter/subscribers/{id}"),
            Some("robot"),
            &[("idempotency-key", &key())],
            None,
        )
        .await;
        assert_eq!(one.status_code(), StatusCode::ACCEPTED, "{}", one.json());
        assert_eq!(one.json()["data"]["status"], "pending");
    })
    .await
    .unwrap();
}

mod privacy;
