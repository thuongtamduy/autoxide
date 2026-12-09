//! Dữ liệu cá nhân (bước 37) trên chương trình thật, cả SQLite và Postgres:
//!
//! - bản xuất dữ liệu cá nhân (`GET /api/v1/auth/me/export`) có phần của mọi module giữ dữ liệu của người đó; xoá tài
//!   khoản (`auth`) thì module khác (`notes`, thêm cạnh mọi module của binary) xoá phần của người đó;
//! - khách buộc lưu dữ liệu tại Việt Nam: dời sang placement ở nước khác bị chặn
//!   (`tenant_residency_violation`);
//! - sổ thời hạn lưu của kernel có mục của các module giữ lại.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_kernel::privacy::{DataCategory, Keep};
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::usable::kit::login;

async fn app(test: &TestDatabase, dir: &std::path::Path) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .tenant("acme")
        .placement("abroad")
        .principal("staff", Principal::with_all_permissions(Uuid::from_u128(1)));
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.module(autoxide_notes::module()).build().await.unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..8 {
        let jobs = worker.run_once().await.unwrap();
        let mut events = 0;
        while let Ok(sent) = dispatcher.run_once().await {
            if sent == 0 {
                break;
            }
            events += sent;
        }
        if jobs == 0 && events == 0 {
            break;
        }
    }
}

#[tokio::test]
async fn xoa_tai_khoan_xoa_ghi_chu_va_ban_xuat_co_moi_module() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let platform = app.default_tenant();
        let password = "a long enough password for leaving";
        let account = NewAccount::new("leaving@example.com".to_owned(), "Leaving".to_owned())
            .password(Some(password.to_owned()))
            .admin(true);
        let accounts = app.api::<dyn Accounts>().unwrap();
        let user = accounts.create(&platform, account).await.unwrap().id;
        // Người quản trị khác: xoá được người đang là quản trị (không phải quản trị cuối cùng).
        let keeper =
            NewAccount::new("keeper@example.com".to_owned(), "Keeper".to_owned()).admin(true);
        accounts.create(&platform, keeper).await.unwrap();
        let token = login(&app, "leaving@example.com", password).await;
        let body = json!({"title": "Diary", "body": "Private thoughts"});
        let (status, created) = call(&app, Method::POST, "/notes", &token, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        // Bản xuất của chính người đó: phần `auth` và phần của mọi module giữ dữ liệu của họ.
        let (status, export) = call(&app, Method::GET, "/auth/me/export", &token, None).await;
        assert_eq!(status, StatusCode::OK, "{export}");
        assert_eq!(export["data"]["auth"]["profile"]["email"], "leaving@example.com", "{export}");
        assert_eq!(export["data"]["notes"][0]["title"], "Diary", "{export}");
        // Cùng sổ của kernel, gọi thẳng (như yêu cầu của chủ thể qua kênh khác).
        let data = app.modules().personal_data().export(&platform, user).await.unwrap();
        assert_eq!(data["notes"][0]["body"], "Private thoughts", "{data:?}");
        assert!(data["auth"].is_object(), "{data:?}");

        let (_, notes) = call(&app, Method::GET, "/notes", "staff", None).await;
        assert_eq!(notes["data"].as_array().map(Vec::len), Some(1), "{notes}");
        let (status, body) =
            call(&app, Method::DELETE, &format!("/auth/users/{user}"), "staff", None).await;
        assert!(status.is_success(), "{status} {body}");
        settle(&app).await;
        // Tài khoản không còn (bản xuất của `auth` báo không có người này); ghi chú của họ cũng không còn.
        let (status, notes) = call(&app, Method::GET, "/notes", "staff", None).await;
        assert_eq!(status, StatusCode::OK, "{notes}");
        assert_eq!(notes["data"], json!([]), "{notes}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_luu_tai_viet_nam_khong_doi_sang_placement_nuoc_khac() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-residency-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let acme = app.tenant("acme").await.unwrap();
        let placements = autoxide_host::tenancy::placements(app.modules(), app.registry()).unwrap();
        placements.set_country("main", Some("VN")).await.unwrap();
        placements.set_country("abroad", Some("SG")).await.unwrap();
        // Không còn REST đặt yêu cầu lưu trữ (module `compliance` đã gỡ): đặt thẳng qua sổ của kernel.
        let set = app.registry().set_residency(acme.id(), Some("vn")).await.unwrap();
        assert_eq!(set.required.as_deref(), Some("VN"));
        assert!(set.compliant());
        // Yêu cầu nước mà placement hiện tại không ở: từ chối, không ghi gì.
        let error = app.registry().set_residency(acme.id(), Some("SG")).await.unwrap_err();
        assert_eq!(error.code(), "tenant_residency_violation");
        assert_eq!(
            app.registry().residency(acme.id()).await.unwrap().required.as_deref(),
            Some("VN")
        );

        let moves = app.api::<TenantMoves>().unwrap();
        let error = moves.start(Actor::system(), "acme", "abroad", false, false).await.unwrap_err();
        assert_eq!(error.code(), "tenant_residency_violation");
        // Bỏ yêu cầu thì dời được (lượt dời không còn bị chặn vì nơi lưu).
        app.registry().set_residency(acme.id(), None).await.unwrap();
        let plan =
            moves.plan("acme", "abroad", false, autoxide_kernel::i18n::Language::En).await.unwrap();
        assert!(plan.blocking.iter().all(|blocker| blocker.code != "tenant_residency_violation"));
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Sổ thời hạn lưu trên chương trình thật có mục của `audit`, `webhooks`, `mail`, `auth`, đọc từ cấu hình hiện tại.
#[tokio::test]
async fn so_thoi_han_luu_co_audit_webhooks_mail_auth() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let catalog = app.modules().retention();
        let find = |name: &str| {
            catalog
                .all()
                .iter()
                .find(|(_, policy)| policy.name == name)
                .unwrap_or_else(|| panic!("{name} thiếu"))
        };
        let (module, audit) = find("audit.entries");
        assert_eq!((*module, audit.keep), ("audit", Keep::UntilDeleted));
        assert_eq!(audit.category, DataCategory::Security);
        assert_eq!(find("webhooks.deliveries").1.keep, Keep::Days(30));
        assert_eq!(find("auth.accounts").1.keep, Keep::UntilDeleted);
        let sessions = &find("auth.sessions").1;
        assert!(matches!(sessions.keep, Keep::Days(days) if days >= 1), "{sessions:?}");
        assert!(sessions.setting.is_some(), "{sessions:?}");
        assert!(find("mail.bounces").1.setting.is_some());
        // Mỗi mục thuộc đúng module khai nó (tên `<module>.<loại>`).
        for (module, policy) in catalog.all() {
            assert!(policy.name.starts_with(&format!("{module}.")), "{module}: {}", policy.name);
        }
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
