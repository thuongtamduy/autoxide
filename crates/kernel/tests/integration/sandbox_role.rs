//! `role_id` của sandbox mới: bộ xác thực biết role (`Authenticator::role_exists` trả `Some`) thì role không
//! có ở khách bị từ chối 422 `tenancy.sandbox_role_not_found`; bộ xác thực không giữ role (`None`, mặc định) thì nhận
//! như trước.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::tenancy::TenantHint;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

/// Role duy nhất có ở khách theo bộ xác thực giả.
const KNOWN: Uuid = Uuid::from_u128(0x501e);

/// Bộ xác thực giả: token → người gọi (điền sau khi dựng app), và biết đúng một role.
#[derive(Default)]
struct Roles(Mutex<HashMap<String, Principal>>);

#[async_trait::async_trait]
impl Authenticator for Roles {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &TenantHint,
    ) -> Result<Principal, Error> {
        let token = authorization.and_then(|value| value.strip_prefix("Bearer ")).unwrap_or("");
        self.0
            .lock()
            .unwrap()
            .get(token)
            .cloned()
            .ok_or_else(|| Error::unauthenticated("token_expired", "Sign in again."))
    }

    async fn role_exists(&self, _: &TenantContext, role: Uuid) -> Result<Option<bool>, Error> {
        Ok(Some(role == KNOWN))
    }
}

async fn create(
    app: &TestApp,
    tenant: &TenantContext,
    token: &str,
    role: Uuid,
) -> (StatusCode, serde_json::Value) {
    let path = format!("/api/v1/kernel/tenants/{}/sandboxes", tenant.id());
    let response = app
        .request(Method::POST, &path)
        .token(token)
        .json(json!({"name": "Try", "role_id": role}))
        .send()
        .await
        .unwrap();
    (response.status_code(), response.json())
}

#[tokio::test]
async fn role_la_bi_tu_choi_khi_bo_xac_thuc_biet_role() {
    TestDatabase::run(async |test| {
        let roles = Arc::new(Roles::default());
        let app = TestApp::builder(test)
            .provide::<dyn Authenticator>(roles.clone())
            .tenant("acme")
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let owner = Principal::new(Uuid::from_u128(1), ["kernel.sandboxes.manage".to_owned()])
            .in_tenant(acme.id());
        roles.0.lock().unwrap().insert("owner".to_owned(), owner);

        let (status, refused) = create(&app, &acme, "owner", Uuid::now_v7()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["code"], "tenancy.sandbox_role_not_found", "{refused}");
        let (status, created) = create(&app, &acme, "owner", KNOWN).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["role_id"], KNOWN.to_string());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_xac_thuc_khong_giu_role_thi_nhan_nhu_truoc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "owner", 1, &["kernel.sandboxes.manage"])
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let (status, created) = create(&app, &acme, "owner", Uuid::now_v7()).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
    })
    .await
    .unwrap();
}

/// Chuỗi sandbox chỉ một bậc: khách gốc mà sổ khách ghi là đang trỏ tới khách khác (`sandbox_of`, dữ liệu hỏng) thì
/// không tạo sandbox từ nó được — không bao giờ thành vòng.
#[tokio::test]
async fn khach_goc_tro_toi_khach_khac_thi_khong_tao_sandbox() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("acme")
            .tenant("other")
            .user_in("acme", "owner", 1, &["kernel.sandboxes.manage"])
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let other = app.tenant("other").await.unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_tenants SET sandbox_of = :origin WHERE id = :id")
            .bind("origin", other.id().as_uuid())
            .bind("id", acme.id().as_uuid())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let (status, refused) = create(&app, &acme, "owner", Uuid::now_v7()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["code"], "tenancy.sandbox_nested", "{refused}");
    })
    .await
    .unwrap();
}

/// Xoá hẳn sandbox còn đang dựng (job `kernel.sandbox_copy` chưa chạy): sandbox bị bỏ dở (`suspended`) ngay, xoá bị từ
/// chối 409 `tenant_erase_provisioning` tới khi job xong; job thấy sandbox bị bỏ dở thì dừng (không dựng, không sao gì
/// vào nó); xoá lần nữa thì xong. Lượt dựng không kích hoạt khách đã bị bỏ dở.
#[tokio::test]
async fn xoa_sandbox_dang_dung_cho_job_dung_roi_xoa() {
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::unstable::tenancy::TenantAdmin;
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "owner", 1, &["kernel.sandboxes.manage"])
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let (status, created) = create(&app, &acme, "owner", Uuid::now_v7()).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["status"], "provisioning", "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let admin = app.api::<TenantAdmin>().unwrap();

        let refused = admin.erase(Actor::system(), &id, "Not needed").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_erase_provisioning");
        assert_eq!(admin.get(&id).await.unwrap().status, "suspended");
        let locked = admin.provision(Actor::system(), &id).await.unwrap_err();
        assert_eq!(locked.code(), "tenant_status_locked");

        // Job chạy: thấy sandbox bị bỏ dở, xong mà không dựng.
        let worker = app.modules().worker(2).unwrap();
        for _ in 0..5 {
            if worker.run_once().await.unwrap() == 0 {
                break;
            }
        }
        assert_eq!(admin.get(&id).await.unwrap().status, "suspended");
        admin.erase(Actor::system(), &id, "Not needed").await.unwrap();
        assert_eq!(admin.get(&id).await.unwrap().status, "deleted");
    })
    .await
    .unwrap();
}
