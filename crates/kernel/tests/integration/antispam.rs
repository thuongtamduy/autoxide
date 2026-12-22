//! Chống spam hai pha: bẫy, token form (thiếu, sai, khác form, hết hạn, quá nhanh), giới hạn
//! theo IP băm và theo người dùng, trùng; nonce chèn trong transaction là idempotency cho người
//! lạ (gửi lại → kết quả cũ, đồng thời → đúng một bản); endpoint lấy token. Chạy trên cả SQLite
//! và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::antispam::{Claim, Limits, SpamGuard, Submission, Verdict};
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::Module;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::Throttle;
use autoxide_kernel::unstable::antispam::{AntispamConfig, content_hash};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

const HELPERS: &[HelperTable] = &[HelperTable::Throttle, HelperTable::AntispamNonces];

struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_throttle",
                |plan| {
                    helper_tables(plan, "demo", HELPERS);
                },
                |plan| {
                    drop_helper_tables(plan, "demo", HELPERS);
                },
            )]
        })
    }
}

async fn setup(test: &TestDatabase) -> (Database, Modules) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let mut modules = Modules::new(vec![Box::new(Demo)]).unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    (database, modules)
}

/// Bộ chống spam với cấu hình riêng (không chờ 3 giây trong test).
fn make_guard(database: &Database, config: AntispamConfig) -> SpamGuard {
    SpamGuard::new(SecretKey::new(database.clone(), None), config)
}

fn quick() -> AntispamConfig {
    AntispamConfig::default().min_fill(Duration::ZERO)
}

fn client(ip: &str) -> ClientInfo {
    ClientInfo::from_ip(ip.parse().unwrap())
}

fn submission<'a>(client: &'a ClientInfo, token: Option<&'a str>) -> Submission<'a> {
    Submission::new("demo:contact", client).form_token(token).content(Some("Hello"))
}

#[tokio::test]
async fn bay_token_va_qua_nhanh() {
    TestDatabase::run(async |test| {
        let (database, modules) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let visitor = client("203.0.113.9");
        let limits = Limits::default();
        // Bộ công bố bởi module nội bộ `antispam`: mặc định giữ lại bài gửi trong 3 giây đầu.
        let default = modules.api::<SpamGuard>().unwrap();
        let issued = default.issue(&tenant, "demo:contact").await.unwrap();
        assert!(issued.submit_after > Timestamp::now());
        let checked = default
            .check(&tenant, &submission(&visitor, Some(&issued.token)), &limits)
            .await
            .unwrap();
        assert_eq!(checked.verdict, Verdict::Quarantine { reasons: vec!["too_fast"] });

        let guard = make_guard(&database, quick());
        let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        let mut trapped = submission(&visitor, Some(&token));
        trapped.honeypot = Some("http://spam.example");
        assert_eq!(
            guard.check(&tenant, &trapped, &limits).await.unwrap().verdict,
            Verdict::Discard { reason: "honeypot" }
        );
        let missing = guard.check(&tenant, &submission(&visitor, None), &limits).await.unwrap_err();
        assert_eq!(missing.code(), "antispam.token_missing");
        let other = guard.issue(&tenant, "demo:other").await.unwrap().token;
        assert_eq!(
            guard
                .check(&tenant, &submission(&visitor, Some(&other)), &limits)
                .await
                .unwrap_err()
                .code(),
            "antispam.token_invalid"
        );
        assert_eq!(
            guard
                .check(&tenant, &submission(&visitor, Some("x.y")), &limits)
                .await
                .unwrap_err()
                .code(),
            "antispam.token_invalid"
        );
        let mut duplicate = submission(&visitor, Some(&token));
        duplicate.duplicate = true;
        assert_eq!(
            guard.check(&tenant, &duplicate, &limits).await.unwrap().verdict,
            Verdict::Quarantine { reasons: vec!["duplicate"] }
        );
        assert_eq!(
            guard
                .check(&tenant, &submission(&visitor, Some(&token)), &limits)
                .await
                .unwrap()
                .verdict,
            Verdict::Accept
        );
        assert_eq!(content_hash("  Hello\n WORLD "), content_hash("hello world"));

        // Token sống 1 giây: sau 2 giây là hết hạn.
        let short = make_guard(&database, quick().token_max_age(Duration::from_secs(1)));
        let token = short.issue(&tenant, "demo:contact").await.unwrap().token;
        tokio::time::sleep(Duration::from_millis(2100)).await;
        assert_eq!(
            short
                .check(&tenant, &submission(&visitor, Some(&token)), &limits)
                .await
                .unwrap_err()
                .code(),
            "antispam.token_expired"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gioi_han_theo_ip_va_nguoi_dung() {
    TestDatabase::run(async |test| {
        let (database, _) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let guard = make_guard(&database, quick());
        let throttle = |limit| Throttle::new("demo", limit, Duration::from_secs(3600)).unwrap();
        let limits = Limits::default().ip(Some(throttle(2))).user(Some(throttle(1)));
        // Cùng khối /24: chung bộ đếm.
        for ip in ["203.0.113.9", "203.0.113.10"] {
            let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
            let visitor = client(ip);
            assert_eq!(
                guard
                    .check(&tenant, &submission(&visitor, Some(&token)), &limits)
                    .await
                    .unwrap()
                    .verdict,
                Verdict::Accept
            );
        }
        let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        let visitor = client("203.0.113.11");
        let third =
            guard.check(&tenant, &submission(&visitor, Some(&token)), &limits).await.unwrap();
        assert_eq!(
            third.verdict,
            Verdict::Discard { reason: "rate_limited" },
            "no error a bot could read"
        );
        let elsewhere = client("198.51.100.1");
        assert_eq!(
            guard
                .check(&tenant, &submission(&elsewhere, Some(&token)), &limits)
                .await
                .unwrap()
                .verdict,
            Verdict::Accept
        );

        // Người gọi đã đăng nhập: không cần token, nhưng bị giới hạn và nhận 429 rõ ràng.
        let website = Principal::new(Uuid::now_v7(), Vec::<String>::new());
        let mut signed = submission(&visitor, None);
        signed.principal = Some(&website);
        assert_eq!(guard.check(&tenant, &signed, &limits).await.unwrap().verdict, Verdict::Accept);
        let error = guard.check(&tenant, &signed, &limits).await.unwrap_err();
        assert_eq!((error.code(), error.retry_after().is_some()), ("antispam.rate_limited", true));
        // Hết hạn mức ở form này không khoá form khác của cùng module.
        let elsewhere = Submission::new("demo:feedback", &visitor).principal(Some(&website));
        let verdict = guard.check(&tenant, &elsewhere, &limits).await.unwrap().verdict;
        assert_eq!(verdict, Verdict::Accept);
        // Quên giới hạn theo người dùng: lỗi của module, không phải "không giới hạn".
        let forgot = guard.check(&tenant, &signed, &Limits::default()).await.unwrap_err();
        assert_eq!(forgot.kind(), autoxide_kernel::error::ErrorKind::Internal);
    })
    .await
    .unwrap();
}

/// Gửi lại cùng token: lần sau nhận kết quả lần đầu; gửi đồng thời: đúng một bản ghi.
#[tokio::test]
async fn nonce_la_idempotency_cho_nguoi_la() {
    TestDatabase::run(async |test| {
        let (database, _) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let guard = make_guard(&database, quick());
        let visitor = client("203.0.113.9");
        let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        let first = guard
            .check(&tenant, &submission(&visitor, Some(&token)), &Limits::default())
            .await
            .unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        assert_eq!(first.claim(&transaction, Some("record-1")).await.unwrap(), Claim::New);
        transaction.commit().await.unwrap();
        let again = guard
            .check(&tenant, &submission(&visitor, Some(&token)), &Limits::default())
            .await
            .unwrap();
        let write_tx = tenant.db().begin_write().await.unwrap();
        let replay = again.claim(&write_tx, Some("record-2")).await.unwrap();
        write_tx.commit().await.unwrap();
        assert_eq!(replay, Claim::Replay { result: Some("record-1".to_owned()) });

        let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        // Mười lần gửi cùng một token đều đã qua pha một trước khi lần nào giữ nonce: chỉ pha hai quyết.
        let mut checks = Vec::new();
        for _ in 0..10 {
            let sent = submission(&visitor, Some(&token));
            checks.push(guard.check(&tenant, &sent, &Limits::default()).await.unwrap());
        }
        let tasks: Vec<_> = checks
            .into_iter()
            .enumerate()
            .map(|(index, checked)| {
                let tenant = tenant.clone();
                tokio::spawn(async move {
                    let transaction = tenant.db().begin_write().await.unwrap();
                    let claim =
                        checked.claim(&transaction, Some(&format!("r{index}"))).await.unwrap();
                    transaction.commit().await.unwrap();
                    claim
                })
            })
            .collect();
        let mut results = Vec::new();
        for task in tasks {
            results.push(task.await.unwrap());
        }
        assert_eq!(results.iter().filter(|claim| **claim == Claim::New).count(), 1, "{results:?}");
        // Mọi lần thua nhận cùng một kết quả: của lần thắng.
        let mut replayed = results.iter().filter(|claim| **claim != Claim::New);
        let first = replayed.next().unwrap();
        assert!(matches!(first, Claim::Replay { result: Some(_) }), "{first:?}");
        assert!(replayed.all(|claim| claim == first), "{results:?}");
    })
    .await
    .unwrap();
}

/// Gửi lại một token đã dùng: không đếm vào giới hạn theo email, nên kẻ xấu không khoá được
/// email của người khác bằng cách gửi lại một token nhiều lần.
#[tokio::test]
async fn gui_lai_token_da_dung_khong_dem_gioi_han() {
    TestDatabase::run(async |test| {
        let (database, _) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let guard = make_guard(&database, quick());
        let email = Throttle::new("demo", 2, Duration::from_secs(3600)).unwrap();
        let limits = Limits::default().email(Some(email));
        let visitor = client("203.0.113.9");
        let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        let mut sent = submission(&visitor, Some(&token));
        sent.email = Some("victim@example.com");
        let first = guard.check(&tenant, &sent, &limits).await.unwrap();
        assert_eq!(first.verdict, Verdict::Accept);
        let transaction = tenant.db().begin_write().await.unwrap();
        assert_eq!(first.claim(&transaction, Some("r1")).await.unwrap(), Claim::New);
        transaction.commit().await.unwrap();
        for _ in 0..5 {
            let again = guard.check(&tenant, &sent, &limits).await.unwrap();
            assert_eq!(again.verdict, Verdict::Accept);
            let write_tx = tenant.db().begin_write().await.unwrap();
            let replay = again.claim(&write_tx, None).await.unwrap();
            write_tx.commit().await.unwrap();
            assert_eq!(replay, Claim::Replay { result: Some("r1".to_owned()) });
        }
        // Chỉ lần đầu được đếm: người thật vẫn gửi được một lần nữa.
        let fresh = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        let mut real = submission(&visitor, Some(&fresh));
        real.email = Some("victim@example.com");
        assert_eq!(guard.check(&tenant, &real, &limits).await.unwrap().verdict, Verdict::Accept);
    })
    .await
    .unwrap();
}

/// Endpoint công khai lấy token: không cần đăng nhập, không cache, phạm vi sai thì 422.
#[tokio::test]
async fn endpoint_lay_token() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use tower::ServiceExt as _;
    TestDatabase::run(async |test| {
        let (_, modules) = setup(test).await;
        let source = ConfigSource::default();
        let mut reader = ConfigReader::new(&source);
        let config = autoxide_kernel::unstable::config::HttpConfig::read(&mut reader);
        let http = reader.finish(config).unwrap().0;
        let api = autoxide_kernel::unstable::http::build(
            &http,
            autoxide_kernel::http::Routes::new(),
            modules.routes(),
            autoxide_kernel::unstable::http::Extras::default().tenancy(modules.tenancy().unwrap()),
        );
        let get = |uri: &str| Request::builder().uri(uri).body(Body::empty()).unwrap();
        let ok = api
            .router
            .clone()
            .into_axum()
            .oneshot(get("/api/v1/antispam/token?scope=demo:contact"))
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.headers()[header::CACHE_CONTROL], "no-store");
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(ok.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert!(body["data"]["token"].as_str().unwrap().contains('.'));
        assert!(body["data"]["challenge"].is_null());
        let bad = api
            .router
            .clone()
            .into_axum()
            .oneshot(get("/api/v1/antispam/token?scope=Bad%20Scope"))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Giải đề ALTCHA v2 như widget: dò bộ đếm từ 0 tới khi khoá khớp `keyPrefix`.
pub(super) fn solve(challenge: &serde_json::Value) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let parameters = &challenge["parameters"];
    let unhex = |text: &str| {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect::<Vec<u8>>()
    };
    let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let (salt, nonce, prefix) = (
        unhex(parameters["salt"].as_str().unwrap()),
        unhex(parameters["nonce"].as_str().unwrap()),
        unhex(parameters["keyPrefix"].as_str().unwrap()),
    );
    let cost = parameters["cost"].as_u64().unwrap();
    for counter in 0u32.. {
        let mut data: Vec<u8> =
            salt.iter().chain(&nonce).copied().chain(counter.to_be_bytes()).collect();
        for _ in 0..cost {
            data = Sha256::digest(&data).to_vec();
        }
        if data.starts_with(&prefix) {
            let payload = serde_json::json!({"challenge": challenge, "solution": {"counter": counter, "derivedKey": hex(&data)}});
            return base64::engine::general_purpose::STANDARD
                .encode(serde_json::to_vec(&payload).unwrap());
        }
    }
    unreachable!()
}

/// Bật ALTCHA: token kèm đề; lời giải đúng thì nhận; thiếu thì `challenge_required`; dùng lời
/// giải của token này cho token khác thì `challenge_failed`.
#[tokio::test]
async fn de_altcha() {
    use autoxide_kernel::unstable::antispam::ChallengeKind;
    TestDatabase::run(async |test| {
        let (database, _) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let guard = make_guard(&database, quick().challenge(ChallengeKind::Altcha { cost: 20 }));
        let visitor = client("203.0.113.9");
        let first = guard.issue(&tenant, "demo:contact").await.unwrap();
        let challenge = first.challenge.clone().unwrap();
        assert_eq!(challenge["parameters"]["algorithm"], "SHA-256");
        let solution = solve(&challenge);
        let mut sent = submission(&visitor, Some(&first.token));
        assert_eq!(
            guard.check(&tenant, &sent, &Limits::default()).await.unwrap_err().code(),
            "antispam.challenge_required"
        );
        sent.challenge = Some(&solution);
        assert_eq!(
            guard.check(&tenant, &sent, &Limits::default()).await.unwrap().verdict,
            Verdict::Accept
        );

        let second = guard.issue(&tenant, "demo:contact").await.unwrap();
        let mut reused = submission(&visitor, Some(&second.token));
        reused.challenge = Some(&solution);
        assert_eq!(
            guard.check(&tenant, &reused, &Limits::default()).await.unwrap_err().code(),
            "antispam.challenge_failed"
        );
    })
    .await
    .unwrap();
}

/// Token form phát ngay trước khi xoay khoá gốc vẫn gửi được khi khoá cũ còn trong
/// `AUTOXIDE_SECRET_KEY_PREVIOUS`; bỏ khoá cũ thì là token sai.
#[tokio::test]
async fn token_ky_bang_khoa_cu_van_nhan_khi_xoay() {
    const OLD: &str = "Zr4Kx9Wq2Lm7Pt5Vb8Nc3Hd6Gf1Js0Ya4Ue7Io2";
    const NEW: &str = "q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
    TestDatabase::run(async |test| {
        let (database, _modules) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let visitor = client("203.0.113.9");
        let limits = Limits::default();
        let guard = |key: SecretKey| SpamGuard::new(key, quick());
        let before = guard(SecretKey::new(database.clone(), Some(OLD.into())));
        let token = before.issue(&tenant, "demo:contact").await.unwrap().token;

        let only_new = guard(SecretKey::new(database.clone(), Some(NEW.into())));
        let refused = only_new.check(&tenant, &submission(&visitor, Some(&token)), &limits).await;
        assert_eq!(refused.unwrap_err().code(), "antispam.token_invalid");

        let rotated = guard(
            SecretKey::new(database.clone(), Some(NEW.into())).with_previous(vec![OLD.into()]),
        );
        let checked =
            rotated.check(&tenant, &submission(&visitor, Some(&token)), &limits).await.unwrap();
        assert_eq!(checked.verdict, Verdict::Accept);
    })
    .await
    .unwrap();
}

/// Giữ nonce gắn đúng khách đã kiểm: transaction của khách khác bị từ chối (không thì token còn dùng lại được ở khách
/// đúng); bài đã bị loại không giữ được gì; scope không nêu module là lỗi của code, không phải của người gửi.
#[tokio::test]
async fn giu_nonce_sai_cach_bi_tu_choi() {
    use autoxide_kernel::error::ErrorKind;
    use autoxide_kernel::tenancy::TenantId;
    use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
    TestDatabase::run(async |test| {
        let (database, _) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let other = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let guard = make_guard(&database, quick());
        let visitor = client("203.0.113.9");
        let limits = Limits::default();
        let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        let sent = submission(&visitor, Some(&token));
        let checked = guard.check(&tenant, &sent, &limits).await.unwrap();
        // Token ký bằng khoá của khách này: ở khách khác là token sai.
        let elsewhere = guard.check(&other, &sent, &limits).await.unwrap_err();
        assert_eq!(elsewhere.code(), "antispam.token_invalid");
        let foreign = other.db().begin_write().await.unwrap();
        let refused = checked.claim(&foreign, None).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Internal);
        foreign.rollback().await.unwrap();
        let own = tenant.db().begin_write().await.unwrap();
        // Quá 255 ký tự: lỗi như nhau trên hai database, trước khi ghi gì; đúng 255 (kể cả chữ nhiều byte) thì được.
        let refused = checked.claim(&own, Some(&"đ".repeat(256))).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Internal);
        assert_eq!(checked.claim(&own, Some(&"đ".repeat(255))).await.unwrap(), Claim::New);

        let trapped = guard.check(&tenant, &sent.honeypot(Some("x")), &limits).await;
        // `own` đang giữ kết nối ghi của SQLite: `check` tới bước bẫy chỉ đọc, nên không chờ nó.
        let refused = trapped.unwrap().claim(&own, None).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Internal);
        own.commit().await.unwrap();

        for scope in ["contact", ":contact", "demo:", "Demo:contact", "de-mo:contact", "de mo:x"] {
            let error = guard.check(&tenant, &Submission::new(scope, &visitor), &limits).await;
            assert_eq!(error.unwrap_err().kind(), ErrorKind::Internal, "{scope}");
        }
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ chưa thấy nonce vừa giữ: gửi lại vẫn được nhận ra (đọc database chính), không đếm vào giới hạn.
#[tokio::test]
async fn gui_lai_duoc_nhan_ra_khi_ban_sao_doc_tre() {
    TestDatabase::run(async |test| {
        let (database, _) = setup(test).await;
        test.freeze_reads(&database).await.unwrap();
        let tenant = TenantContext::default_on(database.clone());
        let guard = make_guard(&database, quick());
        let once = Throttle::new("demo", 1, Duration::from_secs(3600)).unwrap();
        let limits = Limits::default().email(Some(once));
        let visitor = client("203.0.113.9");
        let token = guard.issue(&tenant, "demo:contact").await.unwrap().token;
        let sent = submission(&visitor, Some(&token)).email(Some("ada@example.com"));
        let first = guard.check(&tenant, &sent, &limits).await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        assert_eq!(first.claim(&transaction, Some("r1")).await.unwrap(), Claim::New);
        transaction.commit().await.unwrap();
        for _ in 0..3 {
            let again = guard.check(&tenant, &sent, &limits).await.unwrap();
            assert_eq!(again.verdict, Verdict::Accept);
            let transaction = tenant.db().begin_write().await.unwrap();
            let replay = again.claim(&transaction, None).await.unwrap();
            assert_eq!(replay, Claim::Replay { result: Some("r1".to_owned()) });
            transaction.rollback().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Nonce đã giữ sống lâu hơn mọi hạn mà cấu hình cho phép đặt cho token (một ngày), không theo hạn lúc giữ: tăng cấu hình
/// sau đó không làm token đã dùng dùng lại được sau lượt dọn.
#[tokio::test]
async fn nonce_giu_qua_moi_han_cua_token() {
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Query};
    TestDatabase::run(async |test| {
        let (database, _) = setup(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let guard = make_guard(&database, quick().token_max_age(Duration::from_secs(60)));
        let visitor = client("203.0.113.9");
        let issued = guard.issue(&tenant, "demo:contact").await.unwrap();
        let sent = submission(&visitor, Some(&issued.token));
        let checked = guard.check(&tenant, &sent, &Limits::default()).await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        assert_eq!(checked.claim(&transaction, None).await.unwrap(), Claim::New);
        transaction.commit().await.unwrap();
        let query = Query::select()
            .column(Alias::new("expires_at"))
            .from(Alias::new("demo_antispam_nonces"))
            .to_owned();
        let row = database.write().query_one(&query).await.unwrap().unwrap();
        let kept_until: Timestamp = row.try_get("", "expires_at").unwrap();
        let issued_at = issued.expires_at - autoxide_kernel::time::Duration::from_secs(60);
        assert!(kept_until > issued_at + autoxide_kernel::time::Duration::from_hours(24));
    })
    .await
    .unwrap();
}
