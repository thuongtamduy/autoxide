//! Form công khai của một module ở repo riêng, chỉ bằng API ổn định (như ví dụ "Public forms" của
//! `docs/MODULE_GUIDE.md`): token form + câu đố ALTCHA của `SpamGuard`, giới hạn theo địa chỉ, trần thân request riêng
//! của route cùng `no_store`. Đi qua HTTP như trình duyệt, trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::antispam::{Claim, Limits, SpamGuard, Submission, Verdict};
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    ClientInfo, Queued, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, Migration, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle, address_key};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const HOUR: Duration = Duration::from_secs(3600);
const CONTACT: &str = "/api/v1/forms/contact";
const HELPERS: &[HelperTable] = &[HelperTable::Throttle, HelperTable::AntispamNonces];

struct CreateForms;

impl Migration for CreateForms {
    fn name(&self) -> &'static str {
        "m0001_create_forms"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_t_form_message")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("email", 254))
                .column(schema::text("message"))
                .column(schema::boolean("held"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        helper_tables(plan, "forms", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "forms", HELPERS);
        plan.drop_table("kernel_t_form_message");
    }
}

// Tên bảng `kernel_…`: `#[derive(Record)]` đòi tiền tố của crate đang biên dịch (ở đây là kernel), nên record cũng
// không khai ở `Manifest::records` của `forms`. Module thật đặt `forms_message` và khai nó.
#[derive(Record, Clone, Debug)]
#[record(table = "kernel_t_form_message", scope = tenant)]
struct Message {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    email: String,
    message: String,
    held: bool,
    created_at: Timestamp,
}

/// A contact message.
#[derive(Debug, Deserialize, Validate, Schema)]
struct ContactRequest {
    /// Where to answer.
    #[validate(email, length(max = 254))]
    email: String,
    /// The message.
    #[validate(length(min = 1, max = 5000))]
    message: String,
    /// Leave empty: people do not see this field.
    website: Option<String>,
    /// The token of `GET /api/v1/antispam/token?scope=forms:contact`.
    form_token: Option<String>,
    /// The solution of the challenge that came with the token.
    challenge: Option<String>,
}

struct Contacts {
    guard: Arc<SpamGuard>,
    limits: Limits,
    lookups: Throttle,
}

impl Contacts {
    async fn receive(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        client: &ClientInfo,
        input: ContactRequest,
    ) -> Result<(), Error> {
        let submission = Submission::new("forms:contact", client)
            .principal(principal)
            .honeypot(input.website.as_deref())
            .form_token(input.form_token.as_deref())
            .challenge(input.challenge.as_deref())
            .email(Some(&input.email))
            .content(Some(&input.message));
        let checked = self.guard.check(tenant, &submission, &self.limits).await?;
        let held = match &checked.verdict {
            Verdict::Accept => false,
            Verdict::Quarantine { .. } => true,
            Verdict::Discard { .. } => return Ok(()),
        };
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        let row = Message {
            id,
            tenant_id: tenant.id().into(),
            email: input.email,
            message: input.message,
            held,
            created_at: Timestamp::now(),
        };
        transaction.insert(row).exec().await?;
        match checked.claim(&transaction, Some(&id.to_string())).await? {
            Claim::New => transaction.commit().await,
            Claim::Replay { .. } => transaction.rollback().await,
        }
    }
}

/// Send a contact message.
#[endpoint(
    post,
    path = "/contact",
    public,
    request_body = ContactRequest,
    responses(
        (status = 202, description = "Received."),
        (status = 400, description = "The form token or the challenge is missing, wrong or expired; codes `antispam.*`.", body = Problem),
        (status = 413, description = "Longer than 4 KiB; code `payload_too_large`.", body = Problem),
        (status = 422, description = "A field is invalid.", body = Problem),
        (status = 429, description = "A signed-in caller sent too many; code `antispam.rate_limited`.", body = Problem),
    )
)]
async fn contact(
    State(contacts): State<Arc<Contacts>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<ContactRequest>,
) -> Result<Queued, Error> {
    contacts.receive(&tenant, principal.as_ref(), &client, input).await?;
    Ok(Queued)
}

/// Whether the office is open; twice per hour for each address.
#[endpoint(
    get,
    path = "/hours",
    public,
    responses(
        (status = 202, description = "Open."),
        (status = 429, description = "Too many requests; code `forms.rate_limited`.", body = Problem),
    )
)]
async fn hours(
    State(contacts): State<Arc<Contacts>>,
    tenant: TenantContext,
    client: ClientInfo,
) -> Result<Queued, Error> {
    let Some(ip) = client.ip else { return Ok(Queued) };
    match contacts.lookups.hit(&tenant, &address_key("hours", ip)).await? {
        Outcome::Allowed => Ok(Queued),
        Outcome::Limited { retry_after } => {
            Err(Error::too_many_requests("forms.rate_limited", "Wait {seconds} seconds.")
                .with_param("seconds", retry_after)
                .with_retry_after(retry_after))
        }
    }
}

struct Forms;

impl Module for Forms {
    fn manifest(&self) -> Manifest {
        Manifest::new("forms", "Public forms.").migrations(|| vec![Box::new(CreateForms)])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let contacts = Arc::new(Contacts {
            guard: context.require::<SpamGuard>()?,
            limits: Limits::default()
                .ip(Some(Throttle::new("forms", 3, HOUR)?))
                .email(Some(Throttle::new("forms", 2, HOUR)?))
                .user(Some(Throttle::new("forms", 1, HOUR)?)),
            lookups: Throttle::new("forms", 2, HOUR)?,
        });
        let form: Routes<Arc<Contacts>> = routes![contact];
        let others: Routes<Arc<Contacts>> = routes![hours];
        context.routes(form.body_limit(4 * 1024).no_store().merge(others).with_state(contacts))
    }
}

async fn app(test: &TestDatabase, settings: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .module(Forms)
        .tenant("acme")
        .tenant("beta")
        .user_in("acme", "website", 0xada, &[])
        .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "x-client-ip")
        .setting("AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS", "0");
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    builder.build().await.unwrap()
}

/// Token form mới cho khách `tenant`, kèm đề (nếu có).
async fn token(app: &TestApp, tenant: &str) -> (String, Value) {
    let request = app.get("/api/v1/antispam/token?scope=forms:contact");
    let answer = request.header("autoxide-tenant", tenant).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    let data = answer.json()["data"].clone();
    (data["token"].as_str().unwrap().to_owned(), data["challenge"].clone())
}

/// Gửi form tới khách `acme` từ địa chỉ `ip`.
async fn send(app: &TestApp, ip: &str, body: Value) -> TestResponse {
    let request = app.post(CONTACT).header("autoxide-tenant", "acme").header("x-client-ip", ip);
    request.json(body).send().await.unwrap()
}

/// Người gửi không phân biệt được kết luận: cùng mã, cùng thân, cùng `no-store`.
fn assert_received(answer: &TestResponse) {
    assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
    assert_eq!(answer.text(), "");
    assert_eq!(answer.header("cache-control"), "no-store");
}

async fn stored(tenant: &TenantContext) -> Vec<Message> {
    tenant.db().read_latest().find::<Message>().all().await.unwrap()
}

#[tokio::test]
async fn nhan_mot_lan_gui_lai_khong_them_bay_va_qua_han_muc_im_lang() {
    TestDatabase::run(async |test| {
        let app = app(test, &[]).await;
        let tenant = app.tenant("acme").await.unwrap();
        let form = |token: &str, email: &str| {
            json!({"email": email, "message": "Hello", "form_token": token})
        };

        let (first, challenge) = token(&app, "acme").await;
        assert!(challenge.is_null());
        for _ in 0..3 {
            // Gửi lại cùng token: trả lời như lần đầu, vẫn một bản ghi.
            assert_received(&send(&app, "203.0.113.9", form(&first, "ada@example.com")).await);
        }
        let rows = stored(&tenant).await;
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].email.as_str(), rows[0].held), ("ada@example.com", false));

        // Bẫy: trả lời như thường, không lưu.
        let (second, _) = token(&app, "acme").await;
        let mut trapped = form(&second, "bot@example.com");
        trapped["website"] = json!("http://spam.example");
        assert_received(&send(&app, "203.0.113.9", trapped).await);
        assert_eq!(stored(&tenant).await.len(), 1);

        // Ba lần mỗi khối địa chỉ (/24) mỗi giờ: lần thứ tư trả lời như thường, không lưu.
        for (index, ip) in ["203.0.113.10", "203.0.113.11", "203.0.113.12"].iter().enumerate() {
            let (fresh, _) = token(&app, "acme").await;
            let email = format!("person{index}@example.com");
            assert_received(&send(&app, ip, form(&fresh, &email)).await);
        }
        assert_eq!(stored(&tenant).await.len(), 3);

        // Thiếu token và token của khách khác: người thật cần biết để tải lại form.
        let missing =
            send(&app, "198.51.100.1", json!({"email": "a@example.com", "message": "x"})).await;
        assert_eq!(missing.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(missing.json()["code"], "antispam.token_missing");
        assert_eq!(missing.header("cache-control"), "no-store");
        let (foreign, _) = token(&app, "beta").await;
        let refused = send(&app, "198.51.100.1", form(&foreign, "a@example.com")).await;
        assert_eq!(refused.json()["code"], "antispam.token_invalid", "{}", refused.text());

        // Website gọi bằng tài khoản: không cần token, có giới hạn riêng và được báo rõ.
        let signed_in = async || {
            let request = app.post(CONTACT).token("website");
            let body = json!({"email": "a@example.com", "message": "From the website"});
            request.json(body).send().await.unwrap()
        };
        assert_received(&signed_in().await);
        assert_eq!(signed_in().await.json()["code"], "antispam.rate_limited");
        assert_eq!(stored(&tenant).await.len(), 4);
    })
    .await
    .unwrap();
}

/// Tràn ở một khách không khoá người dùng của khách khác.
#[tokio::test]
async fn gioi_han_rieng_tung_khach() {
    TestDatabase::run(async |test| {
        let app = app(test, &[]).await;
        let hours = async |tenant: &str| {
            let request = app.get("/api/v1/forms/hours").header("autoxide-tenant", tenant);
            request.header("x-client-ip", "203.0.113.9").send().await.unwrap()
        };
        for _ in 0..2 {
            assert_eq!(hours("acme").await.status_code(), StatusCode::ACCEPTED);
        }
        let limited = hours("acme").await;
        assert_eq!(limited.status_code(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.json()["code"], "forms.rate_limited");
        assert!(limited.header("retry-after").parse::<u64>().unwrap() > 3000);
        assert_eq!(hours("beta").await.status_code(), StatusCode::ACCEPTED);
    })
    .await
    .unwrap();
}

/// Bật ALTCHA: token kèm đề, thiếu lời giải thì 400, lời giải đúng thì nhận.
#[tokio::test]
async fn cau_do_chong_may() {
    TestDatabase::run(async |test| {
        let settings =
            [("AUTOXIDE_ANTISPAM_CHALLENGE", "altcha"), ("AUTOXIDE_ANTISPAM_ALTCHA_COST", "10")];
        let app = app(test, &settings).await;
        let (token, challenge) = token(&app, "acme").await;
        let mut form = json!({"email": "ada@example.com", "message": "Hello", "form_token": token});
        let refused = send(&app, "203.0.113.9", form.clone()).await;
        assert_eq!(refused.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(refused.json()["code"], "antispam.challenge_required");
        form["challenge"] = json!(crate::antispam::solve(&challenge));
        assert_received(&send(&app, "203.0.113.9", form).await);
        assert_eq!(stored(&app.tenant("acme").await.unwrap()).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Câu trả lời không lộ kết luận: điền bẫy hay không, lần đầu được lưu hay bị bỏ, thì cùng một yêu cầu nhận cùng một câu.
#[tokio::test]
async fn cau_tra_loi_khong_lo_ket_luan() {
    TestDatabase::run(async |test| {
        let settings =
            [("AUTOXIDE_ANTISPAM_CHALLENGE", "altcha"), ("AUTOXIDE_ANTISPAM_ALTCHA_COST", "10")];
        let app = app(test, &settings).await;
        let ip = "203.0.113.9";
        let answer = async |body: Value| {
            let answer = send(&app, ip, body).await;
            (answer.status_code(), answer.text())
        };
        // Không token: bẫy có hay không cũng là lỗi thiếu token.
        let plain = json!({"email": "ada@example.com", "message": "Hello"});
        let mut trapped = plain.clone();
        trapped["website"] = json!("x");
        let expected = answer(plain.clone()).await;
        assert_eq!(expected.0, StatusCode::BAD_REQUEST);
        assert_eq!(answer(trapped.clone()).await, expected);

        // Bài đầu được lưu (không bẫy) và bài đầu bị bỏ (bẫy): gửi lại y nguyên, hay không kèm lời giải, đều như nhau.
        let mut seen = Vec::new();
        for form in [plain, trapped] {
            let (token, challenge) = token(&app, "acme").await;
            let mut whole = form.clone();
            whole["form_token"] = json!(token);
            let mut bare = whole.clone();
            whole["challenge"] = json!(crate::antispam::solve(&challenge));
            bare.as_object_mut().unwrap().remove("website");
            seen.push([answer(whole.clone()).await, answer(whole).await, answer(bare).await]);
        }
        assert_eq!(seen[0], seen[1]);
        assert_eq!(seen[0][0].0, StatusCode::ACCEPTED);
        assert_eq!(seen[0][2].0, StatusCode::BAD_REQUEST);
        assert_eq!(stored(&app.tenant("acme").await.unwrap()).await.len(), 1);
    })
    .await
    .unwrap();
}
