//! Cài đặt khách thừa (module đã gỡ khỏi chương trình): REST không xoá được (`tenant_setting_unknown`);
//! `StaleTenantSettings` tìm ở mọi khách (một khách database chung, một khách database riêng), giữ cài đặt còn khai và
//! cài đặt của module đang tắt (`keep`), xoá phần còn lại kèm event `kernel.setting_changed` cho audit. Chạy trên cả
//! SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::StaleTenantSettings;
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};

const GREETING: TenantSetting = TenantSetting::new("demo.greeting", "Greeting shown on the site.");

struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").tenant_settings([GREETING])
    }
}

/// Một dòng cài đặt ghi thẳng vào database, như module cũ đã ghi.
async fn store(tenant: &TenantContext, name: &str, secret: bool) {
    let insert = Query::insert()
        .into_table(Alias::new("kernel_tenant_settings"))
        .columns(
            ["tenant_id", "name", "value", "secret", "updated_by", "updated_at"].map(Alias::new),
        )
        .values_panic([
            tenant.id().as_uuid().into(),
            name.into(),
            "v1.sealed-looking-value".into(),
            secret.into(),
            Option::<uuid::Uuid>::None.into(),
            Timestamp::now().into(),
        ])
        .to_owned();
    tenant.database().write().execute(&insert).await.unwrap();
}

/// Tên cài đặt còn lưu của `tenant`.
async fn stored(tenant: &TenantContext) -> Vec<String> {
    let select = Query::select()
        .column(Alias::new("name"))
        .from(Alias::new("kernel_tenant_settings"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .order_by(Alias::new("name"), sea_orm::sea_query::Order::Asc)
        .to_owned();
    let rows = tenant.database().read().query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get::<String>("", "name").unwrap()).collect()
}

/// Số event `kernel.setting_changed` của `tenant`.
async fn changed_events(tenant: &TenantContext) -> usize {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("name")).eq("kernel.setting_changed"))
        .to_owned();
    tenant.database().read().query_all(&select).await.unwrap().len()
}

#[tokio::test]
async fn don_cai_dat_khong_module_nao_khai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("c")
            .tenant_dedicated("b")
            .user_in("b", "token-b", 1, &["kernel.settings.manage"])
            .module(Demo)
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        // `c` cùng database với `a`, cùng một cài đặt thừa: mỗi khách xoá đúng dòng của mình, một event của mình.
        let c = app.tenant("c").await.unwrap();
        store(&c, "gone.connection.smtp.password", true).await;
        store(&a, "gone.connection.smtp.password", true).await;
        store(&a, "demo.greeting", false).await;
        store(&a, "resting.flag", false).await;
        store(&b, "gone.limit", false).await;

        // REST không với tới: cài đặt không ai khai.
        let answer =
            app.delete("/api/v1/kernel/settings/gone.limit").token("token-b").send().await.unwrap();
        assert_eq!(answer.status_code(), 422, "{}", answer.text());
        assert_eq!(answer.json()["code"], "tenant_setting_unknown");

        let stale = app.api::<StaleTenantSettings>().unwrap();
        // `resting` là module có trong chương trình nhưng đang tắt: giữ.
        let keep = ["resting"];
        let found: Vec<(String, String, bool)> = stale
            .find(&keep)
            .await
            .unwrap()
            .settings
            .into_iter()
            .map(|setting| (setting.tenant, setting.name, setting.secret))
            .collect();
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.contains(&(
            "c".to_owned(),
            "gone.connection.smtp.password".to_owned(),
            true
        )));
        assert!(found.contains(&(
            "a".to_owned(),
            "gone.connection.smtp.password".to_owned(),
            true
        )));
        assert!(found.contains(&("b".to_owned(), "gone.limit".to_owned(), false)));
        // Chạy thử không đổi gì.
        assert_eq!(stored(&a).await.len(), 3);
        assert_eq!(changed_events(&a).await, 0);

        let removed = stale.prune(&keep).await.unwrap();
        assert_eq!(removed.skipped_tenants, 0);
        assert_eq!(removed.settings.len(), 3, "{removed:?}");
        assert_eq!(stored(&a).await, ["demo.greeting", "resting.flag"]);
        assert!(stored(&b).await.is_empty() && stored(&c).await.is_empty());
        // Mỗi cài đặt bị xoá một event, ở database của chính khách đó (audit nhận từ đây).
        let events =
            async || (changed_events(&a).await, changed_events(&b).await, changed_events(&c).await);
        assert_eq!(events().await, (1, 1, 1));
        // Chạy lại: không còn gì, không thêm event.
        assert!(stale.prune(&keep).await.unwrap().settings.is_empty());
        assert_eq!(events().await, (1, 1, 1));
        // Không truyền `keep`: cài đặt của module đang tắt cũng bị coi là thừa (bên gọi phải truyền).
        let names: Vec<String> = stale
            .find(&[])
            .await
            .unwrap()
            .settings
            .into_iter()
            .map(|setting| setting.name)
            .collect();
        assert_eq!(names, ["resting.flag"]);
    })
    .await
    .unwrap();
}
