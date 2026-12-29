//! Test của module `privacy`, trên database gate đang chọn (chạy cả SQLite và Postgres). `TestApp` dựng module như
//! binary dựng; gọi qua REST và qua client MCP thật.

mod account_races;
mod accounts;
mod after_deletion;
mod agent_consent;
mod agent_erase;
mod agent_refusals;
mod answer_order;
mod birth_date;
mod breaches;
mod children;
mod consent;
mod consent_batch;
mod consent_proof;
mod consent_races;
mod contact_confirm;
mod contact_races;
mod contact_staff_confirm;
mod controller;
mod dossier_updates;
mod dossiers;
mod export;
mod figures;
mod finishing;
mod gone;
mod gone_elsewhere;
mod key_rotation;
mod legal_basis;
mod lift;
mod locations;
mod mcp;
mod public_notice;
mod read_only;
mod reconsent;
mod representative;
mod request_contact;
mod request_handling;
mod request_links;
mod request_reminders;
mod requests;
mod restrictions;
mod subject_data;
mod subject_requests;
mod subjects;
mod versions;
mod withdraw_closing;

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::database::Database;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::accounts::AccountLockOut;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;
use uuid::Uuid;

/// Hai người dùng thường (chủ thể dữ liệu).
pub(crate) const ADA: u128 = 0xada;
pub(crate) const BOB: u128 = 0xb0b;
/// Nhân sự bảo vệ dữ liệu: mọi permission `privacy.*` ở nút gốc.
pub(crate) const DPO: u128 = 0xd90;

pub(crate) const ALL: [&str; 10] = [
    "privacy.purposes.manage",
    "privacy.consents.read",
    "privacy.consents.record",
    "privacy.requests.read",
    "privacy.requests.manage",
    "privacy.requests.export",
    "privacy.breaches.read",
    "privacy.breaches.manage",
    "privacy.dossiers.read",
    "privacy.dossiers.manage",
];

/// Ngày sinh để hôm nay (giờ Việt Nam) người đó vừa tròn `years` tuổi được nửa năm. Dùng thay cho năm sinh viết cứng:
/// "trẻ em" viết cứng thì vài năm nữa lớn lên và test đỏ.
pub(crate) fn born_years_ago(years: i32) -> Date {
    let today = crate::rules::vietnam_date(Timestamp::now());
    today.checked_add_months(-(years * 12 + 6)).unwrap()
}

pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    // Người phụ trách một chi nhánh: có đủ permission nhưng chỉ ở nút nhánh, không ở gốc.
    let branch = OrgId::from_uuid(Uuid::from_u128(0xb4a));
    let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Tenant)).collect();
    TestApp::builder(test)
        .user("ada", ADA, &[])
        .user("bob", BOB, &[])
        .user("dpo", DPO, &ALL)
        .member("branch", 0xb4a, branch, &grants)
        // Xử lý yêu cầu ở gốc, nhưng quyền xuất dữ liệu chỉ ở nhánh: không được xuất.
        .principal(
            "half",
            Principal::with_grants(
                Uuid::from_u128(0x4a1f),
                [
                    (
                        "privacy.requests.manage".to_owned(),
                        Grant::new(root_of(DEFAULT_TENANT), Scope::Tenant),
                    ),
                    ("privacy.requests.export".to_owned(), Grant::new(branch, Scope::Tenant)),
                ],
            ),
        )
        // Chỉ xử lý yêu cầu, không có quyền xuất.
        .user("clerk", 0xc1e, &["privacy.requests.manage"])
        // Ghi hồ sơ pháp nhân được mà không đọc được.
        .user("writer", 0x3a1, &["privacy.dossiers.manage"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Gọi `/api/v1/privacy{uri}`; trả trạng thái và thân JSON.
pub(crate) async fn rest(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/privacy{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (status, json)
}

/// Xoá chủ thể không tài khoản `id`, không hỏi module khác (test của phần đó ở `subject_data.rs`).
pub(crate) async fn erase_subject(
    app: &TestApp,
    who: &str,
    id: impl std::fmt::Display,
) -> (StatusCode, Value) {
    let body = serde_json::json!({"skip_modules": true});
    rest(app, "POST", &format!("/subjects/{id}/erase"), who, Some(body)).await
}

/// Tài khoản `user_id` bị khoá hết cửa vào, như module tài khoản: gọi trong transaction khoá rồi commit.
pub(crate) async fn lock_out(app: &TestApp, tenant: &TenantContext, user_id: Uuid) {
    let transaction = tenant.db().begin_write().await.unwrap();
    let listener = app.api::<dyn AccountLockOut>().unwrap();
    listener.locked_out(&transaction, tenant, user_id).await.unwrap();
    transaction.commit().await.unwrap();
}

/// Tên các event module đã ghi, theo thứ tự.
pub(crate) async fn events(database: &Database) -> Vec<String> {
    let sql = "SELECT name FROM privacy_events ORDER BY id";
    let rows: Vec<(String,)> =
        autoxide_testkit::all_tenants(database).read().sql(sql).all().await.unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

/// Một mục đích mẫu do `dpo` khai; trả thân trả lời.
pub(crate) async fn purpose(app: &TestApp, key: &str) -> Value {
    let body = serde_json::json!({
        "key": key,
        "name": "Promotional emails",
        "notice": "We send offers to your email. Controller: Example Co. You may withdraw at any time.",
        "data_kinds": ["email"],
    });
    let (status, created) = rest(app, "POST", "/purposes", "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"].clone()
}
