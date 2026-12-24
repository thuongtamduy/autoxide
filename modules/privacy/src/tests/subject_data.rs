//! Xuất / xoá mọi dữ liệu về người không có tài khoản, qua điểm móc `SubjectData` của các module khác: gom đủ, xoá chạy
//! lại an toàn khi một module lỗi, hai khách tách biệt, sai giá trị thì không module nào bị hỏi, email không nằm lại ở đâu.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    ConsentChannel, Subject, SubjectConsent, SubjectConsents, SubjectData,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ALL, events, purpose, rest};

const EMAIL: &str = "walk.in@example.com";
const PHONE: &str = "+84912345678";

/// Module giả giữ dữ liệu theo người, như bảng của module thật: (khách, người, nội dung).
#[derive(Default)]
pub(super) struct Store {
    rows: Mutex<Vec<(Uuid, Subject, &'static str)>>,
    /// Lần xoá kế tiếp lỗi.
    failing: AtomicBool,
    /// Mọi người module từng được hỏi.
    asked: Mutex<Vec<Subject>>,
}

impl Store {
    pub(super) fn add(&self, tenant: &TenantContext, subject: Subject, text: &'static str) {
        self.rows.lock().unwrap().push((tenant.id().as_uuid(), subject, text));
    }

    pub(super) fn texts(&self) -> BTreeSet<&'static str> {
        self.rows.lock().unwrap().iter().map(|(_, _, text)| *text).collect()
    }
}

#[autoxide_kernel::async_trait]
impl SubjectData for Store {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        self.asked.lock().unwrap().push(subject.clone());
        let rows = self.rows.lock().unwrap();
        let mine: Vec<&str> = rows
            .iter()
            .filter(|(owner, who, _)| *owner == tenant.id().as_uuid() && who == subject)
            .map(|(_, _, text)| *text)
            .collect();
        Ok(if mine.is_empty() { Value::Null } else { json!(mine) })
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        self.asked.lock().unwrap().push(subject.clone());
        if self.failing.swap(false, Ordering::SeqCst) {
            return Err(Error::internal("the forms table is broken"));
        }
        let owner = tenant.id().as_uuid();
        self.rows.lock().unwrap().retain(|(tenant, who, _)| !(*tenant == owner && who == subject));
        Ok(())
    }
}

/// Module `name` giữ `Store`, khai điểm móc như module ở repo riêng.
pub(super) struct Holder(pub &'static str, pub Arc<Store>);

impl Module for Holder {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "Keeps data about people without an account.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn SubjectData>(self.1.clone())
    }
}

struct World {
    app: TestApp,
    forms: Arc<Store>,
    orders: Arc<Store>,
}

async fn world(test: &TestDatabase) -> World {
    let (forms, orders) = (Arc::new(Store::default()), Arc::new(Store::default()));
    let robot = Principal::new(Uuid::from_u128(0x70b0), ALL.map(str::to_owned))
        .via_api_key(Uuid::from_u128(0x70))
        .with_actor_kind(ActorKind::Agent);
    let app = TestApp::builder(test)
        .user("ada", super::ADA, &[])
        .user("dpo", super::DPO, &ALL)
        .principal("robot", robot)
        .module(crate::module())
        .module(Holder("forms", forms.clone()))
        .module(Holder("orders", orders.clone()))
        .build()
        .await
        .unwrap();
    World { app, forms, orders }
}

async fn resolve(app: &TestApp, who: &str, kind: &str, value: &str) -> String {
    let body = json!({"kind": kind, "value": value});
    let (status, found) = rest(app, "POST", "/subjects/resolve", who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    found["data"]["id"].as_str().unwrap().to_owned()
}

async fn call(
    app: &TestApp,
    who: &str,
    id: &str,
    action: &str,
    body: Value,
) -> (StatusCode, Value) {
    rest(app, "POST", &format!("/subjects/{id}/{action}"), who, Some(body)).await
}

fn email() -> Subject {
    Subject::Email(EMAIL.to_owned())
}

/// Mọi chữ module `privacy` lưu có thể mang email: event, yêu cầu, chủ thể.
async fn stored(app: &TestApp) -> String {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let mut all = String::new();
    for sql in [
        "SELECT payload FROM privacy_events",
        "SELECT lookup_hash FROM privacy_subject",
        "SELECT COALESCE(evidence, '') FROM privacy_request",
    ] {
        let rows: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        all.extend(rows.into_iter().map(|(text,)| text));
    }
    all
}

/// `modules` của mọi event xuất / xoá chủ thể, theo thứ tự.
async fn subject_events(app: &TestApp) -> Vec<Value> {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
        .read()
        .sql(
            "SELECT payload FROM privacy_events WHERE name IN \
             ('privacy.subject_erased', 'privacy.subject_data_exported') ORDER BY id",
        )
        .all()
        .await
        .unwrap();
    rows.iter()
        .map(|(payload,)| serde_json::from_str::<Value>(payload).unwrap()["modules"].clone())
        .collect()
}

#[tokio::test]
async fn xuat_gom_moi_module_roi_xoa_het() {
    TestDatabase::run(async |test| {
        let World { app, forms, orders } = world(test).await;
        purpose(&app, "newsletter").await;
        let tenant = app.default_tenant();
        forms.add(&tenant, email(), "quote request");
        forms.add(&tenant, Subject::Email("other@example.com".to_owned()), "someone else");
        orders.add(&tenant, email(), "order 7");
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let grant = SubjectConsent::grant("newsletter", 1, ConsentChannel::Web);
        assert!(consents.record_subject_consent(&tenant, &email(), grant).await.unwrap());
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let body = json!({"user_id": id, "kind": "delete", "channel": "paper", "details": "Everything, please."});
        let (status, _) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);

        // Gõ hoa thường, thừa khoảng trắng: module nhận dạng chuẩn hoá.
        let typed = json!({"value": " Walk.In@Example.COM "});
        let (status, exported) = call(&app, "dpo", &id, "export", typed.clone()).await;
        assert_eq!(status, StatusCode::OK, "{exported}");
        assert_eq!(
            exported["data"]["modules"],
            json!({"kernel": null, "forms": ["quote request"], "orders": ["order 7"]})
        );
        assert_eq!(exported["data"]["consents"][0]["channel"], "web");
        assert_eq!(exported["data"]["requests"][0]["kind"], "delete", "{exported}");
        assert_eq!(exported["data"]["requests"][0]["details"], "Everything, please.");
        assert_eq!(*forms.asked.lock().unwrap(), [email()]);

        let (status, answer) = call(&app, "dpo", &id, "erase", typed.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        assert_eq!(forms.texts(), BTreeSet::from(["someone else"]));
        assert!(orders.texts().is_empty());
        assert!(!consents.has_subject_consent(&tenant, &email(), "newsletter").await.unwrap());
        // Yêu cầu xoá của họ đóng, bằng chứng nêu module đã xoá.
        let (_, listed) = rest(&app, "GET", &format!("/requests?user_id={id}"), "dpo", None).await;
        assert_eq!(
            listed["data"][0]["evidence"]["subject_erased"],
            json!({"by": Uuid::from_u128(super::DPO), "modules": ["kernel", "forms", "orders"]}),
            "{listed}"
        );
        assert_eq!(listed["data"][0]["status"], "completed");
        // Gọi lại: chủ thể không còn.
        let (status, problem) = call(&app, "dpo", &id, "erase", typed).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("privacy.subject_not_found"))
        );
        // Ghi nhận ai đã lấy dữ liệu; email không nằm lại ở đâu.
        let names = events(app.database()).await;
        for name in ["privacy.subject_data_exported", "privacy.subject_erased"] {
            assert!(names.iter().any(|event| event == name), "{names:?}");
        }
        assert!(!stored(&app).await.to_lowercase().contains("walk.in"));
    })
    .await
    .unwrap();
}

/// Một module lỗi: lệnh báo lỗi, chủ thể và yêu cầu của họ còn nguyên, module khác vẫn được hỏi; gọi lại thì xong.
#[tokio::test]
async fn module_loi_thi_goi_lai_xoa_tiep() {
    TestDatabase::run(async |test| {
        let World { app, forms, orders } = world(test).await;
        let tenant = app.default_tenant();
        forms.add(&tenant, email(), "quote request");
        orders.add(&tenant, email(), "order 7");
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let body = json!({"user_id": id, "kind": "delete", "channel": "paper"});
        rest(&app, "POST", "/requests", "dpo", Some(body)).await;

        forms.failing.store(true, Ordering::SeqCst);
        let value = json!({"value": EMAIL});
        let (status, problem) = call(&app, "dpo", &id, "erase", value.clone()).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("kernel.subject_data_failed"))
        );
        // Nêu tên module, không lộ câu lỗi của nó.
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains("forms") && !detail.contains("broken"), "{detail}");
        assert_eq!(forms.texts(), BTreeSet::from(["quote request"]));
        assert!(orders.texts().is_empty(), "module sau module lỗi vẫn xoá phần của mình");
        let (status, _) = rest(&app, "GET", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK);
        let (_, listed) = rest(&app, "GET", &format!("/requests?user_id={id}"), "dpo", None).await;
        assert_eq!(listed["data"][0]["closed_at"], Value::Null, "{listed}");
        assert!(!events(app.database()).await.iter().any(|name| name == "privacy.subject_erased"));

        let (status, _) = call(&app, "dpo", &id, "erase", value).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(forms.texts().is_empty());
    })
    .await
    .unwrap();
}

/// Hai lệnh xoá cùng lúc: đúng một lệnh xoá chủ thể, lệnh kia thấy đã xoá; đúng một event.
#[tokio::test]
async fn hai_lenh_xoa_cung_luc() {
    TestDatabase::run(async |test| {
        let World { app, forms, .. } = world(test).await;
        forms.add(&app.default_tenant(), email(), "quote request");
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let value = json!({"value": EMAIL});
        let (one, two) = tokio::join!(
            call(&app, "dpo", &id, "erase", value.clone()),
            call(&app, "dpo", &id, "erase", value.clone()),
        );
        let mut statuses = [one.0.as_u16(), two.0.as_u16()];
        statuses.sort_unstable();
        assert_eq!(statuses, [204, 404], "{one:?} {two:?}");
        assert!(forms.texts().is_empty());
        let erased = events(app.database()).await;
        assert_eq!(erased.iter().filter(|name| *name == "privacy.subject_erased").count(), 1);
    })
    .await
    .unwrap();
}

/// Thiếu giá trị, giá trị của người khác, giá trị thừa: từ chối, không module nào bị hỏi.
#[tokio::test]
async fn gia_tri_phai_dung_cua_chu_the() {
    TestDatabase::run(async |test| {
        let World { app, forms, .. } = world(test).await;
        let tenant = app.default_tenant();
        forms.add(&tenant, Subject::Email("other@example.com".to_owned()), "someone else");
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let contact = Uuid::from_u128(0xc0).to_string();
        let contact_id = resolve(&app, "dpo", "contact", &contact).await;
        for action in ["export", "erase"] {
            for (id, body, field, code) in [
                (&id, json!({}), "value", "required"),
                (&id, json!({"value": "other@example.com"}), "value", "mismatch"),
                (&id, json!({"value": PHONE}), "value", "email"),
                (&id, json!({"value": EMAIL, "skip_modules": true}), "skip_modules", "forbidden"),
                (&contact_id, json!({"value": contact}), "value", "forbidden"),
            ] {
                let (status, problem) = call(&app, "dpo", id, action, body.clone()).await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{action} {body}: {problem}");
                assert_eq!(problem["errors"][0]["field"], field, "{action} {body}: {problem}");
                assert_eq!(problem["errors"][0]["code"], code, "{action} {body}: {problem}");
                assert!(!problem.to_string().contains("walk.in"), "{problem}");
                assert!(!problem.to_string().contains("other@"), "{problem}");
            }
            // Người dùng: qua tài khoản, dù bỏ qua module.
            let ada = resolve(&app, "dpo", "user", &Uuid::from_u128(super::ADA).to_string()).await;
            let (status, problem) =
                call(&app, "dpo", &ada, action, json!({"skip_modules": true})).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::CONFLICT, Some("privacy.subject_is_user"))
            );
            let (status, _) = call(&app, "ada", &id, action, json!({"value": EMAIL})).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        assert!(forms.asked.lock().unwrap().is_empty());
        assert_eq!(forms.texts(), BTreeSet::from(["someone else"]));
    })
    .await
    .unwrap();
}

/// Số điện thoại chuẩn hoá; bản ghi người không cần giá trị; `skip_modules` chỉ xoá phần của `privacy`.
#[tokio::test]
async fn so_dien_thoai_ban_ghi_nguoi_va_bo_qua_module() {
    TestDatabase::run(async |test| {
        let World { app, forms, .. } = world(test).await;
        let tenant = app.default_tenant();
        let contact = Uuid::from_u128(0xc0);
        forms.add(&tenant, Subject::Phone(PHONE.to_owned()), "call me");
        forms.add(&tenant, Subject::Contact(contact), "customer card");
        forms.add(&tenant, email(), "quote request");

        let phone = resolve(&app, "dpo", "phone", "0084 912 345 678").await;
        let (_, exported) =
            call(&app, "dpo", &phone, "export", json!({"value": "+84 (912) 345-678"})).await;
        assert_eq!(exported["data"]["modules"]["forms"], json!(["call me"]), "{exported}");
        let skip = json!({"skip_modules": true});
        // Bản ghi người: ID đã biết, nên module vẫn được hỏi dù gửi `skip_modules`.
        let card = resolve(&app, "dpo", "contact", &contact.to_string()).await;
        let (_, exported) = call(&app, "dpo", &card, "export", skip.clone()).await;
        assert_eq!(exported["data"]["modules"]["forms"], json!(["customer card"]), "{exported}");
        assert_eq!(call(&app, "dpo", &card, "erase", skip.clone()).await.0, StatusCode::NO_CONTENT);
        assert_eq!(forms.texts(), BTreeSet::from(["call me", "quote request"]));

        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let (status, exported) = call(&app, "dpo", &id, "export", skip.clone()).await;
        assert_eq!((status, &exported["data"]["modules"]), (StatusCode::OK, &Value::Null));
        assert_eq!(call(&app, "dpo", &id, "erase", skip).await.0, StatusCode::NO_CONTENT);
        assert_eq!(forms.texts(), BTreeSet::from(["call me", "quote request"]));
        // Event nói rõ module nào đã được hỏi, và lần nào bỏ qua chúng.
        let reached: Vec<Value> = subject_events(&app).await;
        // Bản xuất gom theo tên module, lần xoá theo thứ tự đăng ký.
        let exported = json!(["forms", "kernel", "orders"]);
        let erased = json!(["kernel", "forms", "orders"]);
        assert_eq!(reached, [exported.clone(), exported, erased, Value::Null, Value::Null]);
    })
    .await
    .unwrap();
}

/// Người tự xin link: nhân sự chỉ thấy ID. Địa chỉ của chính họ còn trong yêu cầu thì dùng được mà không cần nêu; địa chỉ
/// của người khác (người giám hộ, nhân sự ghi thay) thì không.
#[tokio::test]
async fn dung_dia_chi_cua_chinh_ho_trong_yeu_cau() {
    TestDatabase::run(async |test| {
        let World { app, forms, .. } = world(test).await;
        forms.add(&app.default_tenant(), email(), "quote request");
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        for (contact, status) in [
            ("parent@example.com", StatusCode::UNPROCESSABLE_ENTITY),
            ("Walk.In@example.com", StatusCode::NO_CONTENT),
        ] {
            let body = json!({"user_id": id, "kind": "access", "channel": "paper", "contact_email": contact});
            let (made, request) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
            assert_eq!(made, StatusCode::CREATED, "{request}");
            let (got, answer) = call(&app, "dpo", &id, "erase", json!({})).await;
            assert_eq!(got, status, "{contact}: {answer}");
        }
        assert!(forms.texts().is_empty());
        assert_eq!(*forms.asked.lock().unwrap(), [email()]);
    })
    .await
    .unwrap();
}

/// Cùng một email ở hai khách chung database: mỗi khách chỉ xuất, xoá phần của mình; ID chủ thể của khách kia là 404.
#[tokio::test]
async fn hai_khach_tach_biet() {
    TestDatabase::run(async |test| {
        let forms = Arc::new(Store::default());
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .module(crate::module())
            .module(Holder("forms", forms.clone()))
            .build()
            .await
            .unwrap();
        forms.add(&app.tenant("one").await.unwrap(), email(), "at one");
        forms.add(&app.tenant("two").await.unwrap(), email(), "at two");
        let one = resolve(&app, "dpo-one", "email", EMAIL).await;
        let two = resolve(&app, "dpo-two", "email", EMAIL).await;
        let value = json!({"value": EMAIL});
        for action in ["export", "erase"] {
            let (status, _) = call(&app, "dpo-two", &one, action, value.clone()).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
        }
        let (_, exported) = call(&app, "dpo-one", &one, "export", value.clone()).await;
        assert_eq!(exported["data"]["modules"]["forms"], json!(["at one"]), "{exported}");
        let (status, _) = call(&app, "dpo-one", &one, "erase", value).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(forms.texts(), BTreeSet::from(["at two"]));
        let (status, _) = rest(&app, "GET", &format!("/subjects/{two}"), "dpo-two", None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ: chủ thể vừa đăng ký, đồng ý vừa ghi vẫn được xuất và xoá.
#[tokio::test]
async fn ban_sao_doc_tre_van_xuat_va_xoa_du() {
    TestDatabase::run(async |test| {
        let World { app, forms, .. } = world(test).await;
        purpose(&app, "newsletter").await;
        test.freeze_reads(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        forms.add(&tenant, email(), "quote request");
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let grant = SubjectConsent::grant("newsletter", 1, ConsentChannel::Web);
        assert!(consents.record_subject_consent(&tenant, &email(), grant).await.unwrap());
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let value = json!({"value": EMAIL});
        let (_, exported) = call(&app, "dpo", &id, "export", value.clone()).await;
        assert_eq!(exported["data"]["consents"].as_array().unwrap().len(), 1, "{exported}");
        // Yêu cầu vừa ghi của người không tài khoản: vẫn biết họ không có tài khoản.
        let body = json!({"user_id": id, "kind": "access", "channel": "paper"});
        let (_, request) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        let uri = format!("/requests/{}/export", request["data"]["id"].as_str().unwrap());
        let (_, problem) = rest(&app, "POST", &uri, "dpo", None).await;
        assert_eq!(problem["code"], "privacy.subject_without_account", "{problem}");
        assert_eq!(call(&app, "dpo", &id, "erase", value).await.0, StatusCode::NO_CONTENT);
        assert!(forms.texts().is_empty());
        assert!(!consents.has_subject_consent(&tenant, &email(), "newsletter").await.unwrap());
    })
    .await
    .unwrap();
}

/// Yêu cầu của người không có tài khoản: bản xuất theo tài khoản không thấy gì về họ nên bị từ chối, chỉ sang đường của
/// chủ thể; xoá một phần vẫn đóng được, bằng chứng ghi là không kiểm dữ liệu còn lại (không ghi "không còn gì").
#[tokio::test]
async fn yeu_cau_cua_nguoi_khong_tai_khoan_di_duong_cua_chu_the() {
    TestDatabase::run(async |test| {
        let World { app, .. } = world(test).await;
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let mut requests = Vec::new();
        for kind in ["access", "delete"] {
            let body = json!({"user_id": id, "kind": kind, "channel": "paper"});
            let (_, made) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
            requests.push(made["data"]["id"].as_str().unwrap().to_owned());
        }
        let export = format!("/requests/{}/export", requests[0]);
        let close = format!("/requests/{}/close", requests[1]);
        let done = json!({"outcome": "completed", "resolution": "Done."});
        let (status, problem) = rest(&app, "POST", &export, "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.subject_without_account"))
        );
        let (status, closed) = rest(&app, "POST", &close, "dpo", Some(done.clone())).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        let confirmed = &closed["data"]["evidence"]["confirmed"];
        assert_eq!(confirmed["by"], Uuid::from_u128(super::DPO).to_string(), "{closed}");
        assert_eq!(confirmed.get("remaining"), Some(&Value::Null), "{closed}");
        let (status, closed) =
            rest(&app, "POST", &format!("/requests/{}/close", requests[0]), "dpo", Some(done))
                .await;
        assert_eq!(status, StatusCode::OK, "{closed}");
    })
    .await
    .unwrap();
}

/// AI agent phải chờ người duyệt ở cả REST và MCP; email trong lệnh không nằm trong yêu cầu duyệt; người gọi thì MCP cho
/// kết quả như REST.
#[tokio::test]
async fn agent_cho_duyet_va_tool_mcp_nhu_rest() {
    TestDatabase::run(async |test| {
        let World { app, forms, .. } = world(test).await;
        forms.add(&app.default_tenant(), email(), "quote request");
        let id = resolve(&app, "dpo", "email", EMAIL).await;
        let input = json!({"id": id, "value": EMAIL});
        for (action, name) in [("export", "export_subject"), ("erase", "erase_subject")] {
            let answer = app
                .post(&format!("/api/v1/privacy/subjects/{id}/{action}"))
                .token("robot")
                .header("Idempotency-Key", &Uuid::now_v7().to_string())
                .json(json!({"value": EMAIL}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{action}");
            let agent = app.mcp("robot").await.unwrap();
            let refused =
                agent.call_tool(tool(&format!("privacy.{name}"), input.clone())).await.unwrap();
            assert_eq!(refused.structured_content.unwrap()["code"], "approval_required", "{name}");
            agent.cancel().await.unwrap();
        }
        assert!(forms.asked.lock().unwrap().is_empty());
        let details: Vec<(Option<String>,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT details FROM kernel_approval_requests")
                .all()
                .await
                .unwrap()
        };
        assert!(!details.is_empty());
        for (details,) in &details {
            assert!(!details.as_deref().unwrap_or_default().contains("walk.in"), "{details:?}");
        }

        // Được duyệt thì lệnh của agent chạy thật, tới module.
        let key = Uuid::now_v7().to_string();
        let send = async |approval: Option<&str>| {
            let mut request = app
                .post(&format!("/api/v1/privacy/subjects/{id}/export"))
                .token("robot")
                .header("Idempotency-Key", &key)
                .json(json!({"value": EMAIL}));
            if let Some(approval) = approval {
                request = request.header("Autoxide-Approval", approval);
            }
            request.send().await.unwrap()
        };
        let asked = send(None).await.json()["data"]["id"].as_str().unwrap().to_owned();
        let approve = format!("/api/v1/kernel/approvals/{asked}/approve");
        let approved = app.post(&approve).token("dpo").send().await.unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
        let done = send(Some(&asked)).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
        assert_eq!(done.json()["data"]["modules"]["forms"], json!(["quote request"]));

        let dpo = app.mcp("dpo").await.unwrap();
        let exported = dpo.call_tool(tool("privacy.export_subject", input.clone())).await.unwrap();
        let exported = exported.structured_content.unwrap();
        assert_eq!(exported["data"]["modules"]["forms"], json!(["quote request"]), "{exported}");
        dpo.call_tool(tool("privacy.erase_subject", input)).await.unwrap();
        assert!(forms.texts().is_empty());
        let (status, _) = rest(&app, "GET", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}
