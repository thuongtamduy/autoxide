//! Thư cảnh báo refresh token OAuth dùng lại nêu đúng client: client nhận diện bằng tài liệu metadata (CIMD,
//! `client_id` là URL) thì thư nêu host của nó; tên client tự khai độc (xuống dòng, link, rất dài, ký tự điều khiển) thì
//! thư vẫn an toàn — một dòng, cắt ngắn, không thành link. Cả SQLite và Postgres.

use super::refresh_reuse_alert::{refreshing, settle, take};
use super::*;

/// Tên client độc: xuống dòng tách thành "câu hệ thống", link, ký tự điều khiển, đảo chiều chữ, rất dài.
fn evil_name() -> String {
    format!(
        "Support\r\n\r\nYour account is locked. Verify now at https://evil.example/login?u=1 \u{7}\u{1b}[31m \
         \u{202E}moc.live WWW.Evil.Example x@evil.example {}",
        "A".repeat(300)
    )
}

/// Phần tên client trong thư (giữa `the app "` và `", which`).
fn client_in(text: &str) -> &str {
    let start = text.find("the app \"").unwrap() + "the app \"".len();
    let end = text[start..].find("\", which").unwrap() + start;
    &text[start..end]
}

/// Tên client trong thư an toàn: một dòng, tối đa 60 ký tự, không còn dạng link hay địa chỉ.
fn assert_defanged(name: &str) {
    assert!(!name.is_empty());
    assert!(name.chars().count() <= 60, "{name}");
    assert!(!name.chars().any(char::is_control), "{name:?}");
    assert!(!name.contains('\u{202E}'), "{name:?}");
    for link in ["://", "evil.example", "Evil.Example", "WWW.", "@"] {
        assert!(!name.contains(link), "{name}");
    }
}

/// Duyệt `client_id` (đã đăng ký hay CIMD), đổi mã, làm mới một lần rồi gửi lại refresh token cũ: trả thư cảnh báo.
async fn reuse_alert(
    app: &TestApp,
    session: &str,
    services: &crate::testing::Services,
    client_id: &str,
) -> autoxide_kernel::unstable::mail::Mail {
    let redirect = "http://127.0.0.1:40000/cb";
    let token = request_token(app, client_id, redirect).await;
    let decision = json!({"permissions": ["notes.write"]});
    let path = format!("/oauth/requests/{token}/approve");
    let (status, _, approved) = call(app, "POST", &path, Some(session), Some(decision)).await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    let code = query_of(approved["data"]["redirect_to"].as_str().unwrap())["code"].clone();
    let exchanging = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("code_verifier", pkce_verifier()),
        ("client_id", client_id),
        ("redirect_uri", redirect),
    ];
    let (status, tokens) = form(app, "/oauth/token", &exchanging).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    let used = tokens["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(form(app, "/oauth/token", &refreshing(&used, client_id)).await.0, StatusCode::OK);
    settle(app).await;
    services.mails.clear();
    let (status, _) = form(app, "/oauth/token", &refreshing(&used, client_id)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    settle(app).await;
    let mails = take(services);
    assert_eq!(mails.len(), 1, "{:#?}", mails.iter().map(|m| &m.subject).collect::<Vec<_>>());
    mails[0].clone()
}

#[tokio::test]
async fn client_cimd_thu_neu_dung_host_va_ten_doc_van_an_toan() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client_id =
            format!("http://127.0.0.1:{}/client.json", listener.local_addr().unwrap().port());
        let document = json!({
            "client_id": client_id,
            "client_name": evil_name(),
            "redirect_uris": [REDIRECT],
            "token_endpoint_auth_method": "none",
        });
        // Máy chủ tài liệu tối giản: trả cùng một tài liệu JSON cho mọi request.
        let body = document.to_string();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer).await;
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
            }
        });
        let mail = reuse_alert(&app, &session, &services, &client_id).await;
        server.abort();
        // Host của `client_id` (viết không thành link), không phải `-` như client đăng ký động.
        assert!(
            mail.text.contains("identifies itself with: 127[.]0[.]0[.]1.\n"),
            "{}",
            mail.text
        );
        let name = client_in(&mail.text);
        assert!(name.starts_with("Support"), "{name}");
        assert_defanged(name);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn client_dang_ky_dong_ten_doc_thu_mot_dong_khong_thanh_link() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        // Tên ngắn (dưới 60 ký tự): link, ký tự điều khiển, đảo chiều chữ, `@` không được nhờ cắt ngắn mà biến mất.
        let short = "Hi\u{7}\u{202E} https://e.vil/x WWW.e.vil a@e.vil\nok";
        assert!(short.chars().count() < 60);
        let registration = json!({"redirect_uris": [REDIRECT], "client_name": short});
        let (status, client) = register(&app, registration).await;
        assert_eq!(status, StatusCode::CREATED, "{client}");
        let client_id = client["client_id"].as_str().unwrap().to_owned();
        let mail = reuse_alert(&app, &session, &services, &client_id).await;
        assert!(mail.text.contains("identifies itself with: -."), "{}", mail.text);
        let name = client_in(&mail.text);
        assert_defanged(name);
        assert!(!name.contains("e.vil"), "{name}");
        assert!(name.contains("e[.]vil") && name.contains("[at]"), "{name}");
        assert!(name.ends_with("ok"), "giữ cả phần sau xuống dòng, trên cùng dòng: {name}");
    })
    .await
    .unwrap();
}
