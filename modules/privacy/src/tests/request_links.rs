//! Người không có tài khoản tự theo dõi và tự xin link: xem trạng thái yêu cầu bằng token (chỉ loại, trạng thái, mốc
//! ngày; mọi token không hợp lệ cùng một lỗi), xin link bằng email (luôn 202, không tra trong request; job khớp mã băm
//! thì ghi lần xin + event chỉ mang ID; giới hạn theo địa chỉ mạng và theo email, kể cả khi gửi cùng lúc), thư lấy qua
//! `RequestLinks` (token mới, `None` khi chủ thể đã xoá hay lần xin quá hạn), dọn email thô sau một ngày — trên database
//! gate đang chọn.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::subject_requests::service;
use super::{ALL, app, rest};
use crate::api::{RequestLinkNoRecords, RequestLinkReply, RequestLinks};
use crate::entity::RequestLink;

/// Chạy mọi job tới khi hết (cả job nhắc hạn theo lịch).
async fn run_jobs(app: &TestApp) {
    while app.run_jobs().await.unwrap() > 0 {}
}

/// Số job gửi link đã xếp (job xong vẫn giữ dòng, payload đã xoá).
async fn link_jobs(app: &TestApp) -> usize {
    texts(app, "SELECT kind FROM privacy_jobs WHERE kind = 'privacy.send_request_link'").await.len()
}

/// Mọi lần xin link đang giữ (mọi khách).
async fn asks(app: &TestApp) -> Vec<RequestLink> {
    autoxide_testkit::all_tenants(app.database()).read().find::<RequestLink>().all().await.unwrap()
}

const EMAIL: &str = "Walk.In@Example.com";

async fn resolve(app: &TestApp, who: &str, value: &str) -> String {
    let body = json!({"kind": "email", "value": value});
    let (status, found) = rest(app, "POST", "/subjects/resolve", who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    found["data"]["id"].as_str().unwrap().to_owned()
}

async fn request_token(app: &TestApp, who: &str, id: &str) -> String {
    let (status, token) =
        rest(app, "GET", &format!("/subjects/{id}/request-token"), who, None).await;
    assert_eq!(status, StatusCode::OK, "{token}");
    token["data"]["token"].as_str().unwrap().to_owned()
}

/// Gọi endpoint công khai `/api/v1/privacy{uri}` (không đăng nhập), ở khách `tenant` nếu nêu.
async fn public(
    app: &TestApp,
    tenant: Option<&str>,
    uri: &str,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = app.request(Method::POST, &format!("/api/v1/privacy{uri}")).json(body);
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (status, json)
}

async fn status_of(app: &TestApp, tenant: Option<&str>, token: &str) -> (StatusCode, Value) {
    public(app, tenant, "/subject-requests/status", json!({"token": token})).await
}

/// Một cột chữ của mọi dòng (mọi khách).
async fn texts(app: &TestApp, sql: &str) -> Vec<String> {
    let rows: Vec<(String,)> =
        autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
    rows.into_iter().map(|(text,)| text).collect()
}

#[tokio::test]
async fn xem_trang_thai_yeu_cau_bang_token() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        let token = request_token(&app, "dpo", &id).await;
        for kind in ["access", "rectify"] {
            let body = json!({"token": token, "kind": kind, "details": "Private details."});
            let (status, made) = public(&app, None, "/subject-requests", body).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
        }
        // Một yêu cầu nhân sự ghi thay (kênh giấy) cũng là của người đó; một yêu cầu của người khác thì không.
        let body =
            json!({"user_id": id, "kind": "delete", "channel": "paper", "details": "Paper form."});
        let (status, paper) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{paper}");
        let (status, _) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        assert_eq!(status, StatusCode::CREATED);
        // Nhân sự từ chối yêu cầu giấy: có ngày xong.
        let paper_id = paper["data"]["id"].as_str().unwrap();
        let close = json!({"outcome": "rejected", "resolution": "Not enough to identify you.", "refusal_basis": "others_rights"});
        let (status, closed) =
            rest(&app, "POST", &format!("/requests/{paper_id}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");

        let (status, page) = status_of(&app, None, &token).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{page}");
        // Mới trước: yêu cầu giấy đã đóng, rồi hai yêu cầu qua link.
        assert_eq!(
            (rows[0]["kind"].as_str(), rows[0]["status"].as_str()),
            (Some("delete"), Some("rejected"))
        );
        assert!(rows[0]["closed_at"].is_string(), "{page}");
        assert!(rows[1]["closed_at"].is_null(), "{page}");
        for row in rows {
            let mut keys: Vec<&str> = row.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                [
                    "closed_at",
                    "due_at",
                    "extension_days",
                    "extension_reason",
                    "kind",
                    "received_at",
                    "refusal_basis",
                    "resolution",
                    "respond_by",
                    "status"
                ]
            );
        }
        assert!(!page.to_string().contains("Private details"), "{page}");

        // Trang: `limit=1` có con trỏ trang sau.
        let (status, first) =
            public(&app, None, "/subject-requests/status?limit=1", json!({"token": token})).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        assert_eq!(first["data"].as_array().unwrap().len(), 1);
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap();
        let (_, second) = public(
            &app,
            None,
            &format!("/subject-requests/status?limit=1&cursor={cursor}"),
            json!({"token": token}),
        )
        .await;
        assert_eq!(second["data"][0]["kind"], rows[1]["kind"], "{second}");
    })
    .await
    .unwrap();
}

/// Token sai, của khách khác, của chủ thể chưa từng có, của người dùng, của chủ thể đã xoá: cùng một lỗi.
#[tokio::test]
async fn trang_thai_token_khong_hop_le_cung_mot_loi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let id = resolve(&app, "dpo-one", EMAIL).await;
        let token = request_token(&app, "dpo-one", &id).await;
        let one = app.tenant("one").await.unwrap();
        let service = service(&app);
        let future = autoxide_kernel::time::Timestamp::now().as_unix_seconds() + 3600;
        let mut forged = token.clone();
        forged.replace_range(forged.len() - 1.., if token.ends_with('0') { "1" } else { "0" });
        let stranger = service.sign_request_token(&one, Uuid::now_v7(), future).await.unwrap();
        let user = service.sign_request_token(&one, Uuid::from_u128(0xd1), future).await.unwrap();

        let mut answers = Vec::new();
        for (tenant, bad) in [
            ("one", forged.as_str()),
            ("one", stranger.as_str()),
            ("one", user.as_str()),
            ("one", ""),
            ("one", "r1.x.1.y"),
            ("two", token.as_str()),
        ] {
            let answer = status_of(&app, Some(tenant), bad).await;
            assert_eq!(
                (answer.0, answer.1["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("privacy.invalid_request_token")),
                "{bad}"
            );
            answers.push(answer.1["detail"].clone());
        }
        // Hết hạn (chữ ký đúng): lỗi riêng, như đường gửi yêu cầu.
        let past = autoxide_kernel::time::Timestamp::now().as_unix_seconds() - 1;
        let expired = service.sign_request_token(&one, id.parse().unwrap(), past).await.unwrap();
        let answer = status_of(&app, Some("one"), &expired).await;
        assert_eq!(answer.1["code"].as_str(), Some("privacy.request_token_expired"), "{answer:?}");

        // Token đúng ở đúng khách: 200; chủ thể bị xoá: như token sai.
        assert_eq!(status_of(&app, Some("one"), &token).await.0, StatusCode::OK);
        let (status, _) = rest(&app, "DELETE", &format!("/subjects/{id}"), "dpo-one", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let answer = status_of(&app, Some("one"), &token).await;
        assert_eq!(answer.1["code"].as_str(), Some("privacy.invalid_request_token"), "{answer:?}");
        answers.push(answer.1["detail"].clone());
        assert!(
            answers.windows(2).all(|pair| pair[0] == pair[1]),
            "mọi lỗi giống hệt nhau: {answers:?}"
        );
    })
    .await
    .unwrap();
}

/// Xin link: luôn 202 rỗng, không tra trong request; job khớp mã băm thì gắn chủ thể vào lần xin; thư lấy qua
/// `RequestLinks` mang token dùng được. Event có cho MỌI lần xin, giống hệt nhau (chỉ `link_id`, không chủ đề): audit
/// log / webhook không phân biệt địa chỉ khớp hay không.
#[tokio::test]
async fn xin_link_bang_email_khong_do_duoc_ai_co_trong_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        // Chủ thể đã xoá: email của họ không còn khớp.
        let gone = resolve(&app, "dpo", "gone@example.com").await;
        let (status, _) = rest(&app, "DELETE", &format!("/subjects/{gone}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let links = "/subject-requests/links";
        let known = public(&app, None, links, json!({"email": " walk.in@example.COM "})).await;
        let unknown = public(&app, None, links, json!({"email": "ghost@example.com"})).await;
        let erased = public(&app, None, links, json!({"email": "gone@example.com"})).await;
        assert_eq!(known, (StatusCode::ACCEPTED, Value::Null));
        assert_eq!(unknown, known, "cùng một câu trả lời");
        assert_eq!(erased, known, "cùng một câu trả lời");
        let invalid = public(&app, None, links, json!({"email": "not-an-email"})).await;
        assert_eq!(invalid.0, StatusCode::UNPROCESSABLE_ENTITY, "{invalid:?}");
        // Trong request chưa tra gì: ba lần xin như nhau, chưa gắn chủ thể, chưa có event; job chỉ mang ID.
        let pending = asks(&app).await;
        assert_eq!(pending.len(), 3);
        assert!(pending.iter().all(|ask| ask.subject_id.is_none()));
        let jobs = texts(
            &app,
            "SELECT payload FROM privacy_jobs WHERE kind = 'privacy.send_request_link'",
        )
        .await;
        assert_eq!(jobs.len(), 3);
        assert!(
            jobs.iter().all(|payload| payload.contains("link_id") && !payload.contains('@')),
            "{jobs:?}"
        );

        let names = texts(&app, "SELECT name FROM privacy_events").await;
        assert!(!names.iter().any(|name| name == "privacy.request_link_requested"), "{names:?}");
        run_jobs(&app).await;
        // Khớp hay không (lạ, đã xoá): ba dòng đều đã tra, ở lại tới hạn; chỉ dòng khớp gắn chủ thể.
        let all = asks(&app).await;
        assert_eq!(all.len(), 3, "{all:?}");
        assert!(all.iter().all(|ask| ask.resolved_at.is_some()), "{all:?}");
        let found: Vec<RequestLink> =
            all.iter().filter(|ask| ask.subject_id.is_some()).cloned().collect();
        assert_eq!(found.len(), 1, "chỉ email khớp: {found:?}");
        assert_eq!(found[0].email, "walk.in@example.com");
        assert_eq!(found[0].subject_id.map(|id| id.to_string()), Some(id.clone()));
        let ghost = all.iter().find(|ask| ask.email == "ghost@example.com").unwrap().id;
        let payloads = texts(&app, "SELECT payload FROM privacy_events").await;
        for payload in &payloads {
            assert!(!payload.to_lowercase().contains("walk.in"), "{payload}");
            assert!(!payload.contains("r1."), "{payload}");
        }
        let asked: Vec<(String, Option<String>, Option<String>)> =
            autoxide_testkit::all_tenants(app.database())
                .read_latest()
                .sql(
                    "SELECT payload, subject, actor_kind FROM privacy_events \
                 WHERE name = 'privacy.request_link_requested'",
                )
                .all()
                .await
                .unwrap();
        assert_eq!(asked.len(), 3, "mọi lần xin, khớp hay không: {asked:?}");
        for (payload, subject, actor) in &asked {
            let payload: Value = serde_json::from_str(payload).unwrap();
            let keys: Vec<&String> = payload.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["link_id"], "{payload}");
            assert_eq!(subject, &None);
            assert_eq!(actor, &asked[0].2);
        }
        let link_id = found[0].id;

        // Bên gửi thư lấy địa chỉ và token mới; token dùng được ở trang trạng thái.
        let links = app.api::<dyn RequestLinks>().unwrap();
        let tenant = app.default_tenant();
        let Some(RequestLinkReply::Link(mail)) =
            links.request_link_mail(&tenant, link_id).await.unwrap()
        else {
            panic!("a link for the matched address")
        };
        assert_eq!(
            (mail.email.as_str(), mail.locale.as_str(), mail.link.as_deref()),
            ("walk.in@example.com", "en", None)
        );
        assert_eq!(status_of(&app, None, &mail.token).await.0, StatusCode::OK);
        // Địa chỉ không khớp: thư "không có hồ sơ" tới đúng địa chỉ đó.
        assert_eq!(
            links.request_link_mail(&tenant, ghost).await.unwrap(),
            Some(RequestLinkReply::NoRecords(RequestLinkNoRecords::new("ghost@example.com", "en")))
        );
        // ID không có: không có gì để gửi.
        assert!(links.request_link_mail(&tenant, Uuid::now_v7()).await.unwrap().is_none());

        // Chủ thể bị xoá sau lúc xin: lệnh xoá dọn email thô của các lần xin đã gắn — không còn gì để gửi.
        let (status, _) = rest(&app, "DELETE", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(links.request_link_mail(&tenant, link_id).await.unwrap().is_none());
        assert!(
            asks(&app).await.iter().all(|ask| ask.id != link_id),
            "xoá chủ thể xoá cả email thô của lần xin"
        );
    })
    .await
    .unwrap();
}

/// Lần xin quá một ngày: không gửi nữa, và job nhắc hạn xoá email thô.
#[tokio::test]
async fn email_tho_bi_xoa_sau_mot_ngay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        resolve(&app, "dpo", EMAIL).await;
        let service = service(&app);
        let tenant = app.default_tenant();
        service.ask_request_link(&tenant, EMAIL, None, Language::Vi).await.unwrap();
        let found = asks(&app).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].locale, "vi");
        let link_id = found[0].id;
        // Chạy job gửi thẳng (job nhắc hạn chưa chạy lượt nào), sáu lần cùng lúc rồi thêm một lần, như khi job bị giao
        // lại cho nhiều worker: đúng một event.
        let job = crate::request_links::RequestLinkJob { link_id };
        let runs = (0..6).map(|_| service.send_request_link(&tenant, &job));
        for result in futures_util::future::join_all(runs).await {
            result.unwrap();
        }
        service.send_request_link(&tenant, &job).await.unwrap();
        let asked = texts(&app, "SELECT name FROM privacy_events").await;
        assert_eq!(
            asked.iter().filter(|name| *name == "privacy.request_link_requested").count(),
            1
        );
        assert!(matches!(
            service.request_link_mail(&tenant, link_id).await.unwrap(),
            Some(RequestLinkReply::Link(_))
        ));

        // Địa chỉ không khớp ai, job chạy cùng lúc nhiều lần: đúng một event nữa, dòng ở lại (đã tra), thư "không có
        // hồ sơ".
        service.ask_request_link(&tenant, "nobody@example.com", None, Language::Vi).await.unwrap();
        let stranger = asks(&app).await.into_iter().find(|ask| ask.id != link_id).unwrap().id;
        let job = crate::request_links::RequestLinkJob { link_id: stranger };
        let runs = (0..6).map(|_| service.send_request_link(&tenant, &job));
        for result in futures_util::future::join_all(runs).await {
            result.unwrap();
        }
        service.send_request_link(&tenant, &job).await.unwrap();
        let asked = texts(&app, "SELECT name FROM privacy_events").await;
        assert_eq!(
            asked.iter().filter(|name| *name == "privacy.request_link_requested").count(),
            2
        );
        assert!(matches!(
            service.request_link_mail(&tenant, stranger).await.unwrap(),
            Some(RequestLinkReply::NoRecords(_))
        ));
        assert_eq!(asks(&app).await.len(), 2);

        // Lùi lúc xin về 25 giờ trước.
        let old = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(25);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.update::<RequestLink>().set(RequestLink::CREATED_AT, old).exec().await.unwrap();
        transaction.commit().await.unwrap();
        assert!(service.request_link_mail(&tenant, link_id).await.unwrap().is_none());
        assert!(service.request_link_mail(&tenant, stranger).await.unwrap().is_none());
        // Lượt đầu của worker xếp và chạy job nhắc hạn theo lịch: nó dọn dòng quá hạn.
        run_jobs(&app).await;
        assert!(asks(&app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Giới hạn: theo email tối đa 3 lần mỗi ngày (quá thì vẫn 202, không xếp thêm job), kể cả 8 lần gửi cùng lúc; theo
/// địa chỉ mạng tối đa 10 lần mỗi giờ (lần thứ 11 trả 429 kèm số giây chờ).
#[tokio::test]
async fn gioi_han_theo_email_va_dia_chi_mang_ke_ca_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        resolve(&app, "dpo", EMAIL).await;
        let service = service(&app);
        let tenant = app.default_tenant();
        let calls = (0..8).map(|_| service.ask_request_link(&tenant, EMAIL, None, Language::En));
        for result in futures_util::future::join_all(calls).await {
            result.unwrap();
        }
        run_jobs(&app).await;
        assert_eq!(link_jobs(&app).await, 3, "đúng 3 job cho một email");
        assert_eq!(asks(&app).await.len(), 3);

        let ip: std::net::IpAddr = "203.0.113.7".parse().unwrap();
        for n in 0..10 {
            let email = format!("person{n}@example.com");
            service.ask_request_link(&tenant, &email, Some(ip), Language::En).await.unwrap();
        }
        let limited = service
            .ask_request_link(&tenant, "person10@example.com", Some(ip), Language::En)
            .await
            .unwrap_err();
        assert_eq!(limited.code(), "privacy.request_link_rate_limited");
        assert!(limited.retry_after().is_some_and(|seconds| seconds > 0));
        // Địa chỉ mạng khác vẫn xin được.
        let other: std::net::IpAddr = "198.51.100.9".parse().unwrap();
        service
            .ask_request_link(&tenant, "person10@example.com", Some(other), Language::En)
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

/// Trần cả khách: tối đa `PER_TENANT_PER_HOUR` lần xin mỗi giờ (mỗi lần xin gửi một thư, khớp hay không), kể cả từ
/// nhiều địa chỉ mạng và nhiều email khác nhau; quá trần thì 429 `privacy.request_link_busy` có số giây chờ, như nhau
/// với mọi email, không ghi lần xin, không job.
#[tokio::test]
async fn tran_moi_gio_cho_ca_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let service = service(&app);
        let tenant = app.default_tenant();
        let cap = crate::request_links::PER_TENANT_PER_HOUR;
        let ip = |n: u32| std::net::IpAddr::from([198, 51, 100, u8::try_from(n % 250).unwrap()]);
        for n in 0..cap {
            let email = format!("stranger{n}@example.com");
            service.ask_request_link(&tenant, &email, Some(ip(n)), Language::En).await.unwrap();
        }
        resolve(&app, "dpo", EMAIL).await;
        for email in ["late@example.com", EMAIL] {
            let busy = service
                .ask_request_link(&tenant, email, Some(ip(cap)), Language::En)
                .await
                .unwrap_err();
            assert_eq!(busy.code(), "privacy.request_link_busy", "{email}");
            assert!(busy.retry_after().is_some_and(|seconds| seconds > 0));
        }
        assert_eq!(asks(&app).await.len(), usize::try_from(cap).unwrap());
        assert_eq!(link_jobs(&app).await, usize::try_from(cap).unwrap());
    })
    .await
    .unwrap();
}
