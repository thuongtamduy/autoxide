//! Token trong link của thư, đi trọn đường như một module ở repo riêng (module thử chỉ gọi API ổn định; `unstable` chỉ để dựng bảng): link mở ở địa chỉ
//! chung, không header khách; khách lấy từ token, phần thô tra trong đúng khách đó. Token của khách A không mở được gì của
//! khách B, ghép hay đoán kiểu nào cũng vậy; token giả, hết hạn, đã dùng đều một câu trả lời. Cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, Path, State, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Problem;
use autoxide_kernel::secret::{random_token, sha256};
use autoxide_kernel::tenancy::{
    CrossTenant, OptionalTenant, TenantContext, TenantDirectory, link_token, split_link_token,
};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, all_tenants, register_tenant_tables};
use serde_json::{Value, json};
use uuid::Uuid;

/// Địa chỉ API của nền tảng: không khách nào.
const API: &str = "api.platform.test";

const LINK: CrossTenant =
    CrossTenant::new("letters.link", "Open the tenant named by the token of a confirmation link.");

// Bảng tên `kernel_…` vì crate đang biên dịch là `autoxide-kernel` (derive kiểm tiền tố).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_letter_token", scope = tenant)]
struct TokenRow {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    hash: String,
    expires_at: Timestamp,
    used_at: Option<Timestamp>,
}

struct Letters;

impl Module for Letters {
    fn manifest(&self) -> Manifest {
        Manifest::new("letters", "").cross_tenant([LINK])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let tenants = context.kernel::<TenantDirectory>()?;
        context.routes(autoxide_kernel::routes![confirm].with_state(tenants))
    }
}

fn invalid() -> Error {
    Error::bad_request("letters.link_invalid", "This link is not valid; ask for a new one.")
}

/// Confirm an address from the link in a mail.
#[endpoint(
    post,
    path = "/confirm/{token}",
    public,
    params(("token" = String, Path, description = "The token of the link.")),
    responses(
        (status = 204, description = "Confirmed."),
        (status = 400, description = "The link is not valid.", body = Problem),
        (status = 403, description = "The tenant is read-only.", body = Problem),
    )
)]
async fn confirm(
    State(tenants): State<TenantDirectory>,
    OptionalTenant(request): OptionalTenant,
    Path(token): Path<String>,
) -> Result<NoContent, Error> {
    let (tenant, raw) =
        tenants.resolve_link_token(&LINK, request.as_ref(), &token).await?.ok_or_else(invalid)?;
    let hash = sha256(raw);
    let now = Timestamp::now();
    let row = tenant
        .db()
        .read_latest()
        .find::<TokenRow>()
        .filter(TokenRow::HASH.eq(hash))
        .filter(TokenRow::USED_AT.is_null())
        .filter(TokenRow::EXPIRES_AT.gt(now))
        .one()
        .await?
        .ok_or_else(invalid)?;
    tenants.ensure_writable(&tenant).await?;
    let transaction = tenant.db().begin_write().await?;
    let used = transaction
        .update::<TokenRow>()
        .set(TokenRow::USED_AT, Some(now))
        .filter(TokenRow::ID.eq(row.id))
        .filter(TokenRow::USED_AT.is_null())
        .exec()
        .await?;
    if used == 0 {
        return Err(invalid());
    }
    transaction.commit().await?;
    Ok(NoContent)
}

async fn app(test: &TestDatabase) -> TestApp {
    let app = TestApp::builder(test)
        .tenant("a")
        .tenant("b")
        .domain("b", "shop-b.test")
        .user("platform", 9, &["kernel.tenants.operate", "kernel.tenants.manage"])
        .module(Letters)
        .build()
        .await
        .unwrap();
    register_tenant_tables(&["kernel_t_letter_token"]);
    let all = all_tenants(app.database()).begin_write().await.unwrap();
    // `timestamp` của SQLite nhận mọi tên kiểu; Postgres cần kiểu có múi giờ.
    all.sql(
        "CREATE TABLE kernel_t_letter_token (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
         hash varchar(64) NOT NULL, expires_at timestamp with time zone NOT NULL, \
         used_at timestamp with time zone)",
    )
    .execute()
    .await
    .unwrap();
    all.commit().await.unwrap();
    app
}

/// Cấp token cho `tenant`, sống `lifetime`; trả phần thô.
async fn issue(tenant: &TenantContext, lifetime: Duration) -> String {
    let raw = random_token(32).unwrap();
    let transaction = tenant.db().begin_write().await.unwrap();
    let row = TokenRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        hash: sha256(&raw),
        expires_at: Timestamp::now() + lifetime,
        used_at: None,
    };
    transaction.insert(row).exec().await.unwrap();
    transaction.commit().await.unwrap();
    raw
}

/// Hộp thư gọi link ở địa chỉ chung: không header khách, không credential.
async fn open(app: &TestApp, token: &str) -> TestResponse {
    let path = format!("/api/v1/letters/confirm/{token}");
    app.post(&path).host(API).send().await.unwrap()
}

fn code(answer: &TestResponse) -> (StatusCode, Option<String>) {
    let body: Value = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body["code"].as_str().map(str::to_owned))
}

fn refused() -> (StatusCode, Option<String>) {
    (StatusCode::BAD_REQUEST, Some("letters.link_invalid".to_owned()))
}

async fn used(app: &TestApp) -> usize {
    let rows = all_tenants(app.database()).read_latest().find::<TokenRow>().all().await.unwrap();
    rows.iter().filter(|row| row.used_at.is_some()).count()
}

#[tokio::test]
async fn token_cua_khach_nao_chi_mo_khach_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let b = app.tenant("b").await.unwrap();
        let home = app.default_tenant();
        let raw = issue(&a, Duration::from_hours(1)).await;
        let token = link_token(&a, &raw);

        // Phần thô của A sau tiền tố của B, sau tiền tố viết tay của khách mặc định, hay không tiền tố (khách mặc định):
        // tra ở khách khác, không thấy gì.
        let forged_home = format!("t{}.{raw}", home.id().as_uuid().simple());
        // Khách không có thật; sai dạng; dài quá; rỗng phần thô.
        let nobody = format!("t{}.{raw}", Uuid::now_v7().simple());
        let id = a.id().as_uuid().simple().to_string();
        let long = link_token(&a, &"x".repeat(300));
        for bad in [
            link_token(&b, &raw),
            forged_home,
            raw.clone(),
            nobody,
            format!("t{id}."),
            format!("t{id}.{raw}.x"),
            format!("x{id}.{raw}"),
            format!("{token}0"),
            long,
        ] {
            assert_eq!(code(&open(&app, &bad).await), refused(), "{bad}");
        }
        // Trang trên tên miền của B đưa token của A: như token sai.
        let path = format!("/api/v1/letters/confirm/{token}");
        let page = app.post(&path).host(API).header("origin", "https://shop-b.test");
        assert_eq!(code(&page.send().await.unwrap()), refused());
        assert_eq!(used(&app).await, 0, "không token nào bị tiêu");

        // Đúng token: mở đúng khách, một lần.
        assert_eq!(code(&open(&app, &token).await), (StatusCode::NO_CONTENT, None));
        assert_eq!(code(&open(&app, &token).await), refused(), "đã dùng");
        assert_eq!(used(&app).await, 1);
        assert_eq!(split_link_token(&token), Some((Some(a.id()), raw.as_str())));

        // Khách mặc định: token là phần thô, vẫn mở được ở địa chỉ chung.
        let raw = issue(&home, Duration::from_hours(1)).await;
        assert_eq!(link_token(&home, &raw), raw);
        assert_eq!(code(&open(&app, &raw).await), (StatusCode::NO_CONTENT, None));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn token_het_han_va_hai_lan_mo_cung_luc() {
    TestDatabase::run(async |test| {
        let clock = test.clock();
        clock.set("2030-01-01T00:00:00Z".parse().unwrap());
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let token = link_token(&a, &issue(&a, Duration::from_hours(1)).await);
        let late = link_token(&a, &issue(&a, Duration::from_hours(1)).await);

        // Hai lần mở cùng lúc (hộp thư gửi lại): đúng một lần được.
        let (one, two) = tokio::join!(open(&app, &token), open(&app, &token));
        let mut answers = [one.status_code(), two.status_code()];
        answers.sort();
        assert_eq!(answers, [StatusCode::NO_CONTENT, StatusCode::BAD_REQUEST]);

        clock.advance(Duration::from_hours(1));
        assert_eq!(code(&open(&app, &late).await), refused(), "hết hạn");
        assert_eq!(used(&app).await, 1);
    })
    .await
    .unwrap();
}

/// Bản đọc trễ còn thấy token chưa dùng: quyết định đọc bản vừa commit, lần hai vẫn bị từ chối.
#[tokio::test]
async fn ban_doc_tre_khong_mo_lai_token_da_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let token = link_token(&a, &issue(&a, Duration::from_hours(1)).await);
        test.freeze_reads(app.database()).await.unwrap();
        assert_eq!(code(&open(&app, &token).await), (StatusCode::NO_CONTENT, None));
        assert_eq!(code(&open(&app, &token).await), refused());
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc: chỉ người cầm token đúng biết (`tenant_read_only`); token bịa nêu khách đó trả lời như mọi token sai.
/// Khách tạm khoá: mọi token như token sai.
#[tokio::test]
async fn khach_chi_doc_hay_tam_khoa_khong_bi_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let token = link_token(&a, &issue(&a, Duration::from_hours(1)).await);
        let made_up = link_token(&a, "made-up");
        let change = async |body: Value| {
            let path = format!("/api/v1/kernel/tenants/{}", a.id());
            let answer = app.patch(&path).token("platform").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };

        change(json!({"read_only": true})).await;
        let read_only = (StatusCode::FORBIDDEN, Some("tenant_read_only".to_owned()));
        assert_eq!(code(&open(&app, &token).await), read_only);
        assert_eq!(code(&open(&app, &made_up).await), refused());
        change(json!({"read_only": false, "status": "suspended"})).await;
        assert_eq!(code(&open(&app, &token).await), refused());
        change(json!({"status": "active"})).await;
        assert_eq!(code(&open(&app, &token).await), (StatusCode::NO_CONTENT, None));
    })
    .await
    .unwrap();
}
