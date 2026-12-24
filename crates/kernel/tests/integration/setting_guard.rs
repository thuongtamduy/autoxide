//! Bộ kiểm cài đặt cấp khách có ngữ cảnh khách (`contribute::<dyn SettingGuard>`): chạy ở mọi lần đặt / gỡ qua REST và MCP,
//! nhận đúng khách và giá trị (gỡ: `None`), từ chối thì lỗi của module tới người gọi nguyên vẹn và không lưu gì.
//! Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{ProposedSetting, SettingGuard, TenantContext, TenantSetting};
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
    fn settings(&self) -> Vec<&'static str> {
        vec![STRICT.name()]
    }

    async fn check(
        &self,
        _: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        proposed: &ProposedSetting<'_>,
    ) -> Result<(), Error> {
        assert_eq!((proposed.name(), proposed.unit()), (STRICT.name(), None));
        let value = proposed.text();
        assert_eq!(proposed.is_removal(), value.is_none());
        self.0.lock().unwrap().push((tenant.id().as_uuid(), value.map(str::to_owned)));
        if value == Some("on") {
            return Err(Error::conflict("guardz.not_ready", "Not ready for strict mode."));
        }
        Ok(())
    }
}

/// Bộ kiểm cho cài đặt module không khai.
struct Stray(&'static str);

#[async_trait::async_trait]
impl SettingGuard for Stray {
    fn settings(&self) -> Vec<&'static str> {
        vec![self.0]
    }

    async fn check(
        &self,
        _: &autoxide_kernel::db::TenantTx,
        _: &TenantContext,
        _: &ProposedSetting<'_>,
    ) -> Result<(), Error> {
        Ok(())
    }
}

struct Guardz(Calls);

impl Module for Guardz {
    fn manifest(&self) -> Manifest {
        Manifest::new("guardz", "").tenant_settings([STRICT])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // Tên chưa khai, hay cài đặt của module khác (kernel): khởi động báo lỗi.
        for stray in ["guardz.unknown", "kernel.public_url"] {
            assert!(context.contribute::<dyn SettingGuard>(Arc::new(Stray(stray))).is_err());
        }
        context.contribute::<dyn SettingGuard>(Arc::new(Guard(self.0.clone())))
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

const FIRST: TenantSetting = TenantSetting::new("guardx.first", "First of two exclusive modes.");
const SECOND: TenantSetting = TenantSetting::new("guardx.second", "Second of two exclusive modes.");

/// Bật một trong hai bị từ chối khi cài đặt kia đang bật — `other` đọc giá trị đã lưu trong transaction ghi.
struct Exclusive;

#[async_trait::async_trait]
impl SettingGuard for Exclusive {
    fn settings(&self) -> Vec<&'static str> {
        vec![FIRST.name(), SECOND.name()]
    }

    async fn check(
        &self,
        _: &autoxide_kernel::db::TenantTx,
        _: &TenantContext,
        proposed: &ProposedSetting<'_>,
    ) -> Result<(), Error> {
        let other = if proposed.name() == FIRST.name() { SECOND } else { FIRST };
        if proposed.text() == Some("on") && proposed.other(&other) == Some("on") {
            return Err(Error::conflict("guardx.exclusive", "The other mode is on."));
        }
        Ok(())
    }
}

struct Guardx;

impl Module for Guardx {
    fn manifest(&self) -> Manifest {
        Manifest::new("guardx", "").tenant_settings([FIRST, SECOND])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn SettingGuard>(Arc::new(Exclusive))
    }
}

// Hai lần lưu cài đặt có bộ kiểm của cùng khách chạy lần lượt (khoá cài đặt của khách): bật cùng lúc hai chế độ loại trừ
// nhau thì đúng một lần qua — không có khoá thì cả hai đọc "đang tắt" và cùng qua (Postgres). Lặp vài lần để hai bên chen
// nhau.
#[tokio::test]
async fn hai_lan_luu_co_bo_kiem_chay_lan_luot() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Guardx)
            .user("admin", 1, &["kernel.settings.manage"])
            .build()
            .await
            .unwrap();
        let send = async |method: Method, name: &str| {
            let uri = format!("/api/v1/kernel/settings/{name}");
            let mut request = app.request(method.clone(), &uri).token("admin").unchecked();
            if method == Method::PUT {
                request = request.json(json!({"value": "on"}));
            }
            request.send().await.unwrap().status_code()
        };
        for _ in 0..6 {
            let (first, second) =
                tokio::join!(send(Method::PUT, FIRST.name()), send(Method::PUT, SECOND.name()));
            let mut outcomes = [first, second];
            outcomes.sort();
            assert_eq!(outcomes, [StatusCode::OK, StatusCode::CONFLICT]);
            for name in [FIRST.name(), SECOND.name()] {
                assert!(send(Method::DELETE, name).await.is_success());
            }
        }
    })
    .await
    .unwrap();
}
