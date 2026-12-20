//! Người không có tài khoản tự xin lại link yêu cầu trên chương trình thật (`privacy`, `notifications`, `mail` thật),
//! cả SQLite và Postgres: email khớp chủ thể → đúng một thư tới đúng địa chỉ, mang token dùng được ở trang trạng thái;
//! email không khớp → đúng một thư "không có hồ sơ", và mọi bảng của mọi module đổi đúng như lần khớp; event giao lại
//! không gửi thư thứ hai; khách đặt trang `privacy.link.subject_request` → thư mang trang đó, đã điền token.

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

async fn app(test: &TestDatabase, dir: &std::path::Path) -> TestApp {
    app_with(test, dir, &[]).await
}

async fn app_with(test: &TestDatabase, dir: &std::path::Path, extra: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .principal("staff", Principal::with_all_permissions(Uuid::from_u128(1)));
    for (name, value) in extra {
        builder = builder.setting(name, value);
    }
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

/// Chạy job và giao event tới khi hết việc.
async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..12 {
        let jobs = worker.run_once().await.unwrap();
        let mut events = 0;
        while let Ok(sent) = dispatcher.run_once().await {
            if sent == 0 {
                break;
            }
            events += sent;
        }
        if jobs == 0 && events == 0 {
            return;
        }
    }
}

/// Gọi `/api/v1{uri}`, có đăng nhập (`who`) hay không.
async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{uri}")).json(body);
    if let Some(who) = who {
        request = request.token(who);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

/// Thư đã ghi ra thư mục của `mail`, gỡ ngắt dòng mềm (quoted-printable) để token liền một mạch.
fn mails(dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir.join("mail")) else { return Vec::new() };
    entries
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .map(|mail| mail.replace("=\r\n", "").replace("=\n", "").replace("=3D", "="))
        .collect()
}

/// Thư gửi tới `address` (dòng `To:`).
fn mails_to(dir: &std::path::Path, address: &str) -> Vec<String> {
    mails(dir)
        .into_iter()
        .filter(|mail| mail.lines().any(|line| line.starts_with("To:") && line.contains(address)))
        .collect()
}

/// Token `r1.…` đầu tiên trong thư.
fn token_in(mail: &str) -> String {
    let start = mail.find("r1.").expect("thư phải mang token");
    mail[start..].chars().take_while(|c| c.is_ascii_hexdigit() || *c == '.' || *c == 'r').collect()
}

async fn ask(app: &TestApp, email: &str) {
    let (status, body) =
        call(app, Method::POST, "/privacy/subject-requests/links", None, json!({"email": email}))
            .await;
    assert_eq!((status, body), (StatusCode::ACCEPTED, Value::Null));
}

async fn resolve(app: &TestApp, email: &str) {
    let body = json!({"kind": "email", "value": email});
    let (status, found) =
        call(app, Method::POST, "/privacy/subjects/resolve", Some("staff"), body).await;
    assert_eq!(status, StatusCode::OK, "{found}");
}

#[tokio::test]
async fn xin_link_bang_email_thu_toi_dung_nguoi_mot_lan() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-links-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        resolve(&app, "guest@example.com").await;
        ask(&app, "guest@example.com").await;
        ask(&app, "ghost@example.com").await;
        settle(&app).await;

        let sent = mails_to(&dir, "guest@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails(&dir));
        let none = mails_to(&dir, "ghost@example.com");
        assert_eq!(none.len(), 1, "{:?}", mails(&dir));
        assert!(none[0].contains("cannot be used to get one"), "{}", none[0]);
        assert!(!none[0].contains("r1."), "{}", none[0]);
        let token = token_in(&sent[0]);
        let (status, page) = call(
            &app,
            Method::POST,
            "/privacy/subject-requests/status",
            None,
            json!({"token": token}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{token} {page}");

        // Giao lại event (như sau sự cố của bộ phát): không có thư thứ hai.
        let transaction = app.default_tenant().db().begin_write().await.unwrap();
        let reset = transaction
            .sql(
                "UPDATE privacy_events SET delivered_at = NULL, next_attempt_at = :at \
                 WHERE tenant_id = :tenant AND name = 'privacy.request_link_requested'",
            )
            .bind("at", autoxide_kernel::time::Timestamp::now())
            .execute()
            .await
            .unwrap();
        // Mọi lần xin đều có event (khớp hay không): hai lần xin trong test này.
        assert_eq!(reset, 2, "mọi event xin link được giao lại");
        transaction.commit().await.unwrap();
        settle(&app).await;
        let delivered: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT COUNT(*) FROM privacy_events WHERE delivered_at IS NOT NULL AND name = 'privacy.request_link_requested'")
            .all()
            .await
            .unwrap();
        assert_eq!(delivered, [(2,)], "event đã được giao lại");
        assert_eq!(mails_to(&dir, "guest@example.com").len(), 1, "{:?}", mails(&dir));
        assert_eq!(mails_to(&dir, "ghost@example.com").len(), 1, "{:?}", mails(&dir));

        // Khách đặt trang nhận link: thư mang trang đó, đã điền token.
        for (name, value) in [
            ("kernel.public_url", "https://app.example"),
            ("privacy.link.subject_request", "https://app.example/quyen-du-lieu?token={token}"),
        ] {
            let (status, set) = call(
                &app,
                Method::PUT,
                &format!("/kernel/settings/{name}"),
                Some("staff"),
                json!({"value": value}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{name}: {set}");
        }
        resolve(&app, "second@example.com").await;
        ask(&app, "second@example.com").await;
        settle(&app).await;
        let sent = mails_to(&dir, "second@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails(&dir));
        assert!(sent[0].contains("https://app.example/quyen-du-lieu?token=r1."), "{}", sent[0]);
        let token = token_in(&sent[0]);
        let (status, _) = call(
            &app,
            Method::POST,
            "/privacy/subject-requests/status",
            None,
            json!({"token": token}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Bản xuất dữ liệu khách không có lần xin link (`privacy_request_link`): dòng khớp chủ thể có `subject_id`, dòng không
/// khớp thì không — bản xuất chụp lúc đó là lộ địa chỉ có trong sổ.
#[tokio::test]
async fn ban_xuat_khach_khong_co_lan_xin_link() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-links-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        resolve(&app, "guest@example.com").await;
        ask(&app, "guest@example.com").await;
        ask(&app, "ghost@example.com").await;
        let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql("SELECT COUNT(*) FROM privacy_request_link")
            .all()
            .await
            .unwrap();
        assert_eq!(rows, [(2,)]);
        let base = format!("/kernel/tenants/{}/exports", app.default_tenant().id());
        let (status, export) = call(&app, Method::POST, &base, Some("staff"), Value::Null).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        settle(&app).await;
        let id = export["data"]["id"].as_str().unwrap();
        let content =
            app.get(&format!("/api/v1{base}/{id}/content")).token("staff").send().await.unwrap();
        assert_eq!(content.status_code(), StatusCode::OK);
        let content = content.text();
        assert!(content.contains("\"privacy_subject\""), "the export holds privacy data");
        assert!(!content.contains("privacy_request_link"));
        assert!(!content.contains("ghost@example.com"));
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Số dòng của mọi bảng của chương trình (mọi module, kernel), theo tên.
async fn row_counts(app: &TestApp) -> std::collections::BTreeMap<String, i64> {
    let schema = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
    let mut counts = std::collections::BTreeMap::new();
    for table in schema.table_names() {
        let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql(&format!("SELECT COUNT(*) FROM {table}"))
            .all()
            .await
            .unwrap();
        counts.insert(table.to_owned(), rows[0].0);
    }
    counts
}

/// Loại job (`<module>_jobs.kind`) và tên event (`<module>_events.name`) của mọi module, sau mốc `resolve` của test: mỗi
/// lần xin phải thêm cùng một tập.
async fn labels(app: &TestApp) -> Vec<String> {
    let schema = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
    let mut found = Vec::new();
    for table in schema.table_names() {
        let column = if table.ends_with("_jobs") {
            "kind"
        } else if table.ends_with("_events") {
            "name"
        } else {
            continue;
        };
        let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql(&format!(
                "SELECT {column} FROM {table} WHERE {column} LIKE '%request_link%' \
                 OR {column} IN ('mail.send', 'notifications.deliver')"
            ))
            .all()
            .await
            .unwrap();
        found.extend(rows.into_iter().map(|(label,)| format!("{table}:{label}")));
    }
    found
}

/// Số dòng đổi ở từng bảng từ `before` tới `after` (bảng không đổi bỏ qua).
fn changed(
    before: &std::collections::BTreeMap<String, i64>,
    after: &std::collections::BTreeMap<String, i64>,
) -> std::collections::BTreeMap<String, i64> {
    after
        .iter()
        .map(|(table, rows)| (table.clone(), rows - before.get(table).copied().unwrap_or(0)))
        .filter(|(_, delta)| *delta != 0)
        .collect()
}

/// Xin link với địa chỉ khớp chủ thể rồi với địa chỉ không khớp, trên chương trình thật: MỌI bảng của mọi module (event,
/// audit, nhật ký và hàng đợi thư, dòng riêng tư, bộ đếm, dấu "đã gửi", lần xin…) đổi đúng số dòng như nhau, cùng loại
/// job và tên event mới, cả hai đều đúng một thư — không ai đọc database, API hay bản xuất phân biệt được lần xin nào
/// khớp (webhook nhận đúng các event này, giống hệt nhau).
#[tokio::test]
async fn xin_link_khop_va_khong_khop_de_lai_cung_dau_vet() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-links-{}", Uuid::now_v7()));
        // Hạn mức thư của khách theo phút / giờ tắt: bộ đếm đó tạo dòng ở thư đầu của mỗi cửa sổ thời gian, nên số dòng
        // phụ thuộc thứ tự và ranh giới phút, không phụ thuộc lần xin khớp hay không (hai lần đều gửi một thư, tốn hạn
        // mức như nhau).
        let limits =
            [("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "0"), ("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0")];
        let app = app_with(test, &dir, &limits).await;
        resolve(&app, "guest@example.com").await;
        // Một lần xin trước mốc so sánh: dòng đếm chung của cả khách chỉ sinh ở lần xin đầu tiên (một dòng cho mỗi khoá),
        // không theo lần xin nào khớp.
        ask(&app, "warm-up@example.com").await;
        settle(&app).await;
        let start = row_counts(&app).await;
        let labels_before = labels(&app).await;

        ask(&app, "guest@example.com").await;
        settle(&app).await;
        let after_match = row_counts(&app).await;

        ask(&app, "ghost@example.com").await;
        settle(&app).await;
        let after_unknown = row_counts(&app).await;

        let matched = changed(&start, &after_match);
        let unknown = changed(&after_match, &after_unknown);
        assert!(!matched.is_empty());
        assert_eq!(matched, unknown, "matched {matched:?} / unknown {unknown:?}");
        // Loại job và tên event: hai lần xin thêm đúng cùng một tập (mỗi nhãn một số chẵn lần).
        let count = |list: &[String]| {
            let mut counts = std::collections::BTreeMap::<String, i64>::new();
            for item in list {
                *counts.entry(item.clone()).or_insert(0) += 1;
            }
            counts
        };
        let (before, after) = (count(&labels_before), count(&labels(&app).await));
        let added: std::collections::BTreeMap<String, i64> = after
            .iter()
            .map(|(label, n)| (label.clone(), n - before.get(label).copied().unwrap_or(0)))
            .filter(|(_, n)| *n != 0)
            .collect();
        assert!(!added.is_empty());
        assert!(added.values().all(|n| n % 2 == 0), "each label twice: {added:?}");
        assert_eq!(mails_to(&dir, "guest@example.com").len(), 1, "{:?}", mails(&dir));
        assert_eq!(mails_to(&dir, "ghost@example.com").len(), 1, "{:?}", mails(&dir));
        // Nhật ký thư của khách (API) không có dòng nào của hai lần xin.
        let (status, log) =
            call(&app, Method::GET, "/mail/messages", Some("staff"), Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{log}");
        assert_eq!(log["data"], json!([]), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
