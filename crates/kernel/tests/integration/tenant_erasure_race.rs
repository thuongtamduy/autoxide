//! Xoá hẳn khách khi có người mở lại khách giữa chừng (bước 70 P9): bia mộ chỉ ghi khi khách vẫn `suspended`. Nơi
//! lưu giả mở lại khách lúc kernel liệt kê file cần xoá (sau lần kiểm trạng thái cuối) — kernel báo 409
//! `tenant_not_suspended`, không ghi đè thành `deleted`; khoá lại rồi xoá lần nữa thì xong.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::storage::{ByteStream, Storage, StoredFile};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde_json::json;
use uuid::Uuid;

/// Nơi lưu mở lại khách `tenant` (đặt `status = active` ở database điều khiển) đúng một lần, lúc được hỏi danh sách
/// khoá dưới tiền tố của khách.
#[derive(Default)]
struct Reopening {
    inner: MemoryStorage,
    target: Mutex<Option<(Database, Uuid)>>,
}

#[async_trait::async_trait]
impl Storage for Reopening {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }

    async fn get_range(&self, key: &str, range: Range<u64>) -> Result<Option<StoredFile>, Error> {
        self.inner.get_range(key, range).await
    }

    async fn keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let target = self.target.lock().unwrap().take();
        if let Some((control, tenant)) = target
            && prefix == format!("tenants/{tenant}/")
        {
            let reopen = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("status"), "active")
                .and_where(Expr::col(Alias::new("id")).eq(tenant))
                .to_owned();
            control.write().execute(&reopen).await?;
        }
        self.inner.keys_with_prefix(prefix).await
    }
}

async fn status(app: &TestApp, id: Uuid) -> String {
    let answer =
        app.get(&format!("/api/v1/kernel/tenants/{id}")).token("platform").send().await.unwrap();
    answer.json()["data"]["status"].as_str().unwrap_or_default().to_owned()
}

async fn suspend(app: &TestApp, id: Uuid) {
    let body = json!({"status": "suspended", "reason": "Closing"});
    let answer = app
        .patch(&format!("/api/v1/kernel/tenants/{id}"))
        .token("platform")
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
}

async fn erase(app: &TestApp, id: Uuid) -> (u16, serde_json::Value) {
    let body = json!({"confirm": "a", "reason": "Asked to close the account"});
    let answer = app
        .post(&format!("/api/v1/kernel/tenants/{id}/erase"))
        .token("platform")
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code().as_u16(), answer.json())
}

#[tokio::test]
async fn khach_mo_lai_giua_luc_xoa_thi_khong_thanh_bia_mo() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(Reopening::default());
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .provide::<dyn Storage>(storage.clone())
            .tenant("a")
            .user(
                "platform",
                1,
                &["kernel.tenants.read", "kernel.tenants.manage", "kernel.tenants.delete"],
            )
            .build()
            .await
            .unwrap();
        let id = app.tenant("a").await.unwrap().id().as_uuid();
        suspend(&app, id).await;
        *storage.target.lock().unwrap() = Some((app.database().clone(), id));

        let (code, body) = erase(&app, id).await;
        assert_eq!(code, 409, "{body}");
        assert_eq!(body["code"], "tenant_not_suspended", "{body}");
        assert_eq!(status(&app, id).await, "active", "not overwritten to `deleted`");

        // Khoá lại rồi xoá lần nữa: làm nốt, thành bia mộ.
        suspend(&app, id).await;
        let (code, body) = erase(&app, id).await;
        assert_eq!(code, 200, "{body}");
        app.registry().invalidate(autoxide_kernel::tenancy::TenantId::from_uuid(id));
        assert_eq!(status(&app, id).await, "deleted");
    })
    .await
    .unwrap();
}

/// Khách còn lượt xuất chưa xong (hay vừa huỷ): không xoá hẳn được — job còn có thể ghi file sau khi xoá dọn kho của
/// khách, file của khách đã xoá nằm lại mãi. Lượt xong (hay huỷ đã lâu) thì xoá được.
#[tokio::test]
async fn khong_xoa_khach_khi_luot_xuat_con_ghi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .provide::<dyn Storage>(Arc::new(autoxide_testkit::MemoryStorage::new()))
            .tenant("a")
            .user(
                "platform",
                1,
                &["kernel.tenants.read", "kernel.tenants.manage", "kernel.tenants.delete"],
            )
            .build()
            .await
            .unwrap();
        let id = app.tenant("a").await.unwrap().id().as_uuid();
        let exports = app.api::<autoxide_kernel::tenancy::TenantExports>().unwrap();
        let tenant = autoxide_kernel::tenancy::TenantId::from_uuid(id);
        let export = exports
            .request(autoxide_kernel::event::Actor::system(), tenant, "manual")
            .await
            .unwrap();
        suspend(&app, id).await;
        let (code, body) = erase(&app, id).await;
        assert_eq!(code, 409, "{body}");
        assert_eq!(body["code"], "tenant_export_running", "{body}");

        exports
            .cancel(autoxide_kernel::event::Actor::system(), true, tenant, export.id)
            .await
            .unwrap();
        let (code, body) = erase(&app, id).await;
        assert_eq!(body["code"], "tenant_export_running", "vừa huỷ: {body}");
        assert_eq!(code, 409);

        // Huỷ đã quá 10 phút: xoá được.
        let old = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(11);
        let aged = sea_orm::sea_query::Query::update()
            .table(sea_orm::sea_query::Alias::new("kernel_tenant_exports"))
            .value(sea_orm::sea_query::Alias::new("updated_at"), old)
            .to_owned();
        app.database().write().execute(&aged).await.unwrap();
        let (code, body) = erase(&app, id).await;
        assert_eq!(code, 200, "{body}");
        // Khách đã xoá (sổ khách chỉ còn bia mộ): không xin xuất được nữa (trước đây `plans` xin được, job ghi lại event
        // và file sau khi xoá).
        app.registry().invalidate(tenant);
        let refused = exports
            .request(autoxide_kernel::event::Actor::system(), tenant, "manual")
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "tenant_not_found");
    })
    .await
    .unwrap();
}
