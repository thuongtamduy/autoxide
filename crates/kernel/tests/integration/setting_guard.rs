//! Bộ kiểm cài đặt cấp khách có ngữ cảnh khách (`SettingSystem::guard`): chạy ở mọi lần đặt / gỡ qua REST và MCP,
//! nhận đúng khách và giá trị (gỡ: `None`), từ chối thì lỗi của module tới người gọi nguyên vẹn và không lưu gì.
//! Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting};
use autoxide_kernel::unstable::tenancy::{SettingGuard, SettingSystem};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

const STRICT: TenantSetting = TenantSetting::new("guardz.strict", "Strict mode.");

/// Lần gọi bộ kiểm: (khách, giá trị).
type Calls = Arc<Mutex<Vec<(Uuid, Option<String>)>>>;

struct Guard(Calls);

#[async_trait::async_trait]
impl SettingGuard for Guard {
    async fn check(
        &self,
        _: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        value: Option<&str>,
    ) -> Result<(), Error> {
        self.0.lock().unwrap().push((tenant.id().as_uuid(), value.map(str::to_owned)));
        if value == Some("on") {
            return Err(Error::conflict("guardz.not_ready", "Not ready for strict mode."));
        }
        Ok(())
    }
}

struct Guardz(Calls);

impl Module for Guardz {
    fn manifest(&self) -> Manifest {
        Manifest::new("guardz", "").tenant_settings([STRICT])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let system = context.require::<SettingSystem>()?;
        system.guard(STRICT.name(), Arc::new(Guard(self.0.clone())))?;
        // Tên chưa khai: khởi động báo lỗi.
        assert!(system.guard("guardz.unknown", Arc::new(Guard(self.0.clone()))).is_err());
        Ok(())
    }
}

#[tokio::test]
async fn bo_kiem_cai_dat_nhan_khach_va_gia_tri() {
    TestDatabase::run(async |test| {
        let calls = Calls::default();
        let app = TestApp::builder(test)
            .module(Guardz(calls.clone()))
            .tenant("acme")
            .user_in("acme", "admin", 1, &["kernel.settings.manage"])
            .user("staff", 2, &["kernel.tenants.manage"])
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap().id().as_uuid();
        let uri = "/api/v1/kernel/settings/guardz.strict";
        let put = async |value: &str| {
            app.request(Method::PUT, uri)
                .token("admin")
                .json(json!({"value": value}))
                .unchecked()
                .send()
                .await
                .unwrap()
        };

        let answer = put("on").await;
        assert_eq!(answer.status_code(), StatusCode::CONFLICT, "{}", answer.text());
        assert_eq!(answer.json()["code"], "guardz.not_ready");
        let answer = put("off").await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"]["value"], "off");
        // MCP: cùng bộ kiểm.
        let mcp = app.mcp("admin").await.unwrap();
        let refused = mcp
            .call_tool(autoxide_testkit::tool(
                "kernel.set_setting",
                json!({"name": "guardz.strict", "value": "on"}),
            ))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        assert!(format!("{refused:?}").contains("guardz.not_ready"), "{refused:?}");
        // Bị từ chối thì không lưu: vẫn là `off`.
        let listed = app
            .request(Method::GET, "/api/v1/kernel/settings?limit=200")
            .token("admin")
            .send()
            .await
            .unwrap();
        let rows = listed.json()["data"].as_array().unwrap().clone();
        let row = rows.iter().find(|row| row["name"] == "guardz.strict").unwrap();
        assert_eq!(row["value"], "off", "{row}");
        let answer = app.request(Method::DELETE, uri).token("admin").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);

        // Nhân sự nền tảng đặt / gỡ cho khách: cùng bộ kiểm, nhận khách trong đường dẫn.
        let staff_uri = "/api/v1/kernel/tenants/acme/settings/guardz.strict";
        let staff_put = async |value: &str| {
            app.request(Method::PUT, staff_uri)
                .token("staff")
                .json(json!({"value": value}))
                .unchecked()
                .send()
                .await
                .unwrap()
        };
        let answer = staff_put("on").await;
        assert_eq!(answer.status_code(), StatusCode::CONFLICT, "{}", answer.text());
        assert_eq!(answer.json()["code"], "guardz.not_ready");
        let answer = staff_put("off").await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let answer = app.request(Method::DELETE, staff_uri).token("staff").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());

        let seen = calls.lock().unwrap().clone();
        let expected = [Some("on"), Some("off"), Some("on"), None, Some("on"), Some("off"), None]
            .map(|value| (acme, value.map(str::to_owned)));
        assert_eq!(seen, expected);
    })
    .await
    .unwrap();
}
