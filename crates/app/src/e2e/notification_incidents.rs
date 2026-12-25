//! Tin tới người phụ trách từ event do module THẬT phát (không dựng event bằng tay): máy quét không kiểm được file, chuỗi
//! nhật ký kiểm toán bị sửa, lượt nhập / xuất file xong, key và token sắp hết hạn, yêu cầu dữ liệu cá nhân được giao rồi
//! chuyển. Đúng người, đúng một tin. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_files::api::{ScanError, ScanVerdict, Scanner};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::notifications::{account, call, inbox, settle};
use super::usable::kit;

/// Máy quét từ chối mọi file (quá cỡ nó nhận).
struct Refusing;

#[autoxide_kernel::async_trait]
impl Scanner for Refusing {
    async fn scan(&self, _: ByteStream) -> Result<ScanVerdict, ScanError> {
        Err(ScanError::Refused("larger than the scanner accepts".to_owned()))
    }

    async fn ping(&self) -> Result<(), Error> {
        Ok(())
    }

    fn describe(&self) -> String {
        "refusing scanner".to_owned()
    }
}

struct ScannerModule;

impl Module for ScannerModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("fake_scanner", "A fake virus scanner.").provides::<dyn Scanner>()
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn Scanner>(Arc::new(Refusing))
    }
}

/// Mọi module thật, module mẫu `notes` (không bật mặc định: cho lượt nhập / xuất file một loại dữ liệu thật), máy quét giả.
fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    let dir = std::env::temp_dir().join(format!("autoxide-incidents-{}", Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .module(ScannerModule)
        .module(autoxide_notes::module());
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder
}

/// Khách `acme` có quản trị viên và nhân viên là tài khoản thật; `staff` gọi API với các quyền `permissions`.
async fn app(test: &TestDatabase, permissions: &[&str]) -> (TestApp, TenantContext, Uuid, Uuid) {
    // Có người dùng khai sẵn thì app dùng bộ xác thực của testkit; `staff` đặt theo ID tài khoản thật.
    let app = builder(test).tenant("acme").user("nobody", 0xdead, &[]).build().await.unwrap();
    let tenant = app.tenant("acme").await.unwrap();
    let admin = account(&app, &tenant, "admin@acme.example", true).await;
    let staff = account(&app, &tenant, "staff@acme.example", false).await;
    let granted = permissions.iter().map(|name| (*name).to_owned());
    app.users().set("staff", Principal::new(staff, granted).in_tenant(tenant.id()));
    (app, tenant, admin, staff)
}

fn told(who: Uuid, kind: &str) -> (Uuid, String) {
    (who, format!("notifications.{kind}"))
}

#[tokio::test]
async fn may_quet_khong_kiem_duoc_file_bao_nguoi_quan_ly_file() {
    TestDatabase::run(async |test| {
        let (app, tenant, admin, _) = app(test, &["files.upload"]).await;
        let (status, file) =
            super::file_upload::upload(&app, "staff", "big.txt", "text/plain", b"too large").await;
        assert_eq!(status, 200, "{file}");
        settle(&app).await;
        // Người tải lên không giữ `files.manage`: không nhận; người quản lý đúng một tin.
        assert_eq!(inbox(&tenant).await, [told(admin, "file_scan_failed")]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhat_ky_bi_sua_bao_nguoi_kiem_nhat_ky() {
    TestDatabase::run(async |test| {
        let (app, tenant, admin, _) = app(test, &["audit.verify"]).await;
        settle(&app).await;
        assert!(inbox(&tenant).await.is_empty());
        // Sửa thẳng một dòng của khách, như người có quyền ghi database.
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let changed = all
            .sql("UPDATE audit_entry SET action = 'auth.forged' WHERE tenant_id = :owner AND sequence = 1")
            .bind("owner", tenant.id().as_uuid())
            .execute()
            .await
            .unwrap();
        assert_eq!(changed, 1);
        all.commit().await.unwrap();
        // Kiểm hai lần: chuỗi hỏng báo một lần.
        for _ in 0..2 {
            let (status, answer) =
                call(&app, Method::POST, "/audit/verification", "staff", None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            settle(&app).await;
            let (_, answer) = call(&app, Method::GET, "/audit/verification", "staff", None).await;
            assert_eq!(answer["data"]["status"], "broken", "{answer}");
        }
        assert_eq!(inbox(&tenant).await, [told(admin, "audit_chain_broken")]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_xuat_file_xong_bao_nguoi_bam() {
    TestDatabase::run(async |test| {
        // Phiên đăng nhập thật: job kiểm lại quyền của người bấm với `auth`.
        let app = builder(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let (email, password) = ("root@example.com", "correct horse battery staple");
        let root = NewAccount::new(email.to_owned(), "Root".to_owned())
            .password(Some(password.to_owned()))
            .admin(true);
        let root = app.api::<dyn Accounts>().unwrap().create(&tenant, root).await.unwrap().id;
        // Quản trị viên khác không bấm: không nhận gì.
        account(&app, &tenant, "other@example.com", true).await;
        let session = kit::admin_login_in(&app, tenant.slug(), email, password).await;
        let runs = async || {
            let mut rows = inbox(&tenant).await;
            rows.retain(|(_, kind)| kind.contains(".import_") || kind.contains(".export_"));
            rows
        };
        let answer = app
            .request(Method::POST, "/api/v1/kernel/imports?importer=notes.notes")
            .token(&session)
            .header("content-type", "text/csv")
            .bytes("title,body\nFirst,Text\n")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        settle(&app).await;
        assert_eq!(runs().await, [told(root, "import_finished")]);

        let export = json!({"exporter": "notes.notes"});
        let (status, answer) =
            call(&app, Method::POST, "/kernel/exports", &session, Some(export)).await;
        assert!(status.is_success(), "{status} {answer}");
        settle(&app).await;
        assert_eq!(runs().await, [told(root, "import_finished"), told(root, "export_finished")]);
    })
    .await
    .unwrap();
}

/// Job báo hạn của `auth`, xếp tay thay vì chờ lịch hằng giờ.
#[derive(serde::Serialize)]
struct ExpiryNotices {}

impl Job for ExpiryNotices {
    const KIND: &'static str = "auth.expiry_notices";
}

#[tokio::test]
async fn key_dich_vu_va_token_scim_sap_het_han_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let kit::RealApp { app, admin, .. } = kit::real_app(test, &[]).await;
        let app = &app;
        let role = json!({"name": "directory-reader", "permissions": ["auth.users.read"]});
        let role = kit::expect(app, "POST", "/api/v1/auth/roles", &admin, Some(role), 201).await;
        let robot = json!({"name": "Night sync"});
        let robot =
            kit::expect(app, "POST", "/api/v1/auth/service-accounts", &admin, Some(robot), 201)
                .await;
        let (robot, root) = (kit::id(&robot), app.default_tenant().id().as_uuid());
        let roles = json!({"memberships": [{"org_id": root, "role_ids": [kit::id(&role)]}]});
        let uri = format!("/api/v1/auth/users/{robot}/memberships");
        kit::expect(app, "PUT", &uri, &admin, Some(roles), 200).await;
        let expires_at = Timestamp::now() + Duration::from_days(5);
        let key = json!({"name": "nightly", "permissions": ["auth.users.read"], "expires_at": expires_at,
                         "current_password": kit::ADMIN_PASSWORD});
        let uri = format!("/api/v1/auth/service-accounts/{robot}/api-keys");
        kit::expect(app, "POST", &uri, &admin, Some(key), 201).await;
        let token = json!({"name": "Entra", "expires_in_days": 5});
        kit::expect(app, "POST", "/api/v1/auth/scim/tokens", &admin, Some(token), 201).await;

        // Vừa tạo cho năm ngày: chưa báo. Tạo từ lâu: báo mỗi cái một lần, dù job chạy lại.
        let told = async || {
            let transaction =
                autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            JobQueue::new("auth")
                .enqueue_database(&transaction, &ExpiryNotices {}, EnqueueOptions::default())
                .await
                .unwrap();
            transaction.commit().await.unwrap();
            settle(app).await;
            let rows = inbox(&app.default_tenant()).await;
            let mut kinds: Vec<String> = rows.into_iter().map(|(_, kind)| kind).collect();
            kinds.retain(|kind| kind.ends_with("_expiring"));
            kinds.sort();
            kinds
        };
        assert!(told().await.is_empty());
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        for table in ["auth_api_key", "auth_scim_tokens"] {
            let changed = all
                .sql(&format!("UPDATE {table} SET created_at = :at"))
                .bind("at", Timestamp::now() - Duration::from_days(300))
                .execute()
                .await
                .unwrap();
            assert_eq!(changed, 1, "{table}");
        }
        all.commit().await.unwrap();
        for _ in 0..2 {
            assert_eq!(
                told().await,
                ["notifications.api_key_expiring", "notifications.scim_token_expiring"]
            );
        }
    })
    .await
    .unwrap();
}

/// Giao ngay khi vừa ghi yêu cầu, sửa thứ khác, chuyển sang người khác, rồi đóng: mỗi người được giao đúng một tin.
#[tokio::test]
async fn giao_yeu_cau_du_lieu_dung_mot_tin_moi_nguoi() {
    TestDatabase::run(async |test| {
        let (app, tenant, admin, staff) = app(test, &["privacy.requests.manage"]).await;
        let second = account(&app, &tenant, "second@acme.example", false).await;
        let request = json!({"user_id": second, "kind": "access", "channel": "call"});
        let (status, made) =
            call(&app, Method::POST, "/privacy/requests", "staff", Some(request)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let uri = format!("/privacy/requests/{}", made["data"]["id"].as_str().unwrap());
        for body in [
            json!({"assignee_id": admin}),
            json!({"assignee_id": admin, "third_parties": true}),
            json!({"assignee_id": second}),
            // Tự nhận: không báo.
            json!({"assignee_id": staff}),
        ] {
            let (status, answer) = call(&app, Method::PATCH, &uri, "staff", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        settle(&app).await;
        let assigned: Vec<(Uuid, String)> = inbox(&tenant)
            .await
            .into_iter()
            .filter(|(_, kind)| kind == "notifications.privacy_request_assigned")
            .collect();
        assert_eq!(
            assigned,
            [told(admin, "privacy_request_assigned"), told(second, "privacy_request_assigned")]
        );

        let body: Value = json!({"outcome": "completed", "resolution": "Sent"});
        let (status, answer) =
            call(&app, Method::POST, &format!("{uri}/close"), "staff", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        settle(&app).await;
        let rows = inbox(&tenant).await;
        let count = rows.iter().filter(|(_, kind)| kind.ends_with("request_assigned")).count();
        assert_eq!(count, 2, "{rows:?}");
    })
    .await
    .unwrap();
}
