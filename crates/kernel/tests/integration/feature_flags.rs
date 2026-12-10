//! Feature flag theo khách: khai tĩnh trong manifest (khai sai thì không khởi động, hỏi flag chưa khai thì lỗi), thứ tự
//! ghi đè của khách → phần trăm rollout theo người dùng → mặc định, khách này không thấy / không đổi được ghi đè của
//! khách khác, chỉ nhân sự nền tảng đặt rollout toàn hệ thống, REST và MCP cùng kết quả, mỗi thay đổi ghi event cùng
//! transaction. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, OnceLock};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::flags::{FeatureFlags, Flag, FlagSubject};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const BETA: Flag = Flag::new("lab.beta", "The new beta screen.");
const LEGACY: Flag = Flag::new("lab.legacy", "The old screen, being retired.").on_by_default();

/// Module thử: khai hai flag, giữ handle để test hỏi thẳng.
struct Lab {
    flags: Arc<OnceLock<FeatureFlags>>,
    declared: Vec<Flag>,
}

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "").flags(self.declared.clone())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let _ = self.flags.set(context.kernel()?);
        Ok(())
    }
}

const PLATFORM: &str = "platform";

async fn app(test: &TestDatabase) -> (TestApp, FeatureFlags) {
    let flags = Arc::new(OnceLock::new());
    let app = TestApp::builder(test)
        .module(Lab { flags: flags.clone(), declared: vec![BETA, LEGACY] })
        .tenant("acme")
        .tenant("beta")
        .user(PLATFORM, 1, &["kernel.flags.rollout", "kernel.flags.manage", "kernel.flags.read"])
        .user_in(
            "acme",
            "acme-admin",
            2,
            &["kernel.flags.manage", "kernel.flags.read", "kernel.flags.rollout"],
        )
        .user_in("acme", "acme-user", 3, &[])
        .user_in("beta", "beta-admin", 4, &["kernel.flags.manage", "kernel.flags.read"])
        .user_in("beta", "beta-user", 5, &[])
        .build()
        .await
        .unwrap();
    let flags = flags.get().unwrap().clone();
    (app, flags)
}

async fn call(
    app: &TestApp,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, path).token(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let text = answer.text();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Flag của người gọi theo `GET /me/feature-flags`: key → bật.
async fn mine(app: &TestApp, token: &str) -> Vec<(String, bool)> {
    let (status, body) = call(app, token, Method::GET, "/api/v1/me/feature-flags", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|flag| (flag["key"].as_str().unwrap().to_owned(), flag["enabled"].as_bool().unwrap()))
        .collect()
}

fn on(flags: &[(String, bool)], key: &str) -> bool {
    flags.iter().find(|(found, _)| found == key).unwrap().1
}

/// Tên event feature flag đã ghi ở khách `tenant`.
async fn events(tenant: &TenantContext) -> Vec<String> {
    tenant
        .db()
        .read()
        .sql(
            "SELECT name FROM kernel_events WHERE tenant_id = :tenant \
             AND name LIKE 'kernel.%feature_flag_changed' ORDER BY occurred_at, id",
        )
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(name,)| name)
        .collect()
}

#[tokio::test]
async fn khai_sai_thi_khong_khoi_dong() {
    TestDatabase::run(async |test| {
        for declared in [
            vec![Flag::new("other.beta", "Not ours.")],
            vec![BETA, Flag::new("lab.beta", "Twice.")],
            vec![Flag::new("lab.Beta", "Upper case.")],
            vec![Flag::new("lab.empty", " ")],
        ] {
            let built = TestApp::builder(test)
                .module(Lab { flags: Arc::default(), declared: declared.clone() })
                .build()
                .await;
            assert!(built.is_err(), "{declared:?} phải bị từ chối lúc khởi động");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hoi_flag_chua_khai_thi_loi() {
    TestDatabase::run(async |test| {
        let (app, flags) = app(test).await;
        let tenant = app.default_tenant();
        let error = flags.enabled(&Flag::new("lab.nope", "Never declared."), &tenant).await;
        assert_eq!(error.unwrap_err().code(), "internal_error");
        // Cùng key nhưng khác khai báo (mặc định khác) cũng là lỗi lập trình.
        let error = flags.enabled(&BETA.on_by_default(), &tenant).await;
        assert_eq!(error.unwrap_err().code(), "internal_error");
        assert!(!flags.enabled(&BETA, &tenant).await.unwrap());
        assert!(flags.enabled(&LEGACY, &tenant).await.unwrap());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ghi_de_cua_khach_roi_rollout_roi_mac_dinh() {
    TestDatabase::run(async |test| {
        let (app, flags) = app(test).await;
        // Mặc định đã khai.
        let acme = mine(&app, "acme-user").await;
        assert!(!on(&acme, "lab.beta") && on(&acme, "lab.legacy"));

        // Nhân sự nền tảng bật toàn hệ thống: mọi khách thấy.
        let (status, body) = call(
            &app,
            PLATFORM,
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["enabled"], true);
        assert!(on(&mine(&app, "acme-user").await, "lab.beta"));
        assert!(on(&mine(&app, "beta-user").await, "lab.beta"));

        // acme tự tắt: chỉ acme bị tắt, beta vẫn bật.
        let (status, body) = call(
            &app,
            "acme-admin",
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta/tenant",
            Some(json!({"enabled": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["tenant_override"], false);
        assert!(!on(&mine(&app, "acme-user").await, "lab.beta"));
        assert!(on(&mine(&app, "beta-user").await, "lab.beta"));

        // Danh sách của mỗi khách chỉ có ghi đè của chính nó.
        let (_, listed) = call(&app, "acme-admin", Method::GET, "/api/v1/kernel/flags", None).await;
        let beta_flag = listed["data"].as_array().unwrap().iter().find(|f| f["key"] == "lab.beta");
        assert_eq!(beta_flag.unwrap()["tenant_override"], false);
        let (_, listed) = call(&app, "beta-admin", Method::GET, "/api/v1/kernel/flags", None).await;
        let beta_flag = listed["data"].as_array().unwrap().iter().find(|f| f["key"] == "lab.beta");
        assert_eq!(beta_flag.unwrap()["tenant_override"], Value::Null);
        assert_eq!(beta_flag.unwrap()["module"], "lab");
        assert_eq!(beta_flag.unwrap()["declared_default"], false);

        // Bỏ ghi đè: acme theo rollout toàn hệ thống trở lại.
        let (status, body) =
            call(&app, "acme-admin", Method::DELETE, "/api/v1/kernel/flags/lab.beta/tenant", None)
                .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(on(&mine(&app, "acme-user").await, "lab.beta"));

        // Ghi đè bật thắng cả mặc định "tắt" của một flag đã bị nhân sự nền tảng tắt.
        let (status, _) = call(
            &app,
            PLATFORM,
            Method::PUT,
            "/api/v1/kernel/flags/lab.legacy",
            Some(json!({"enabled": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &app,
            "beta-admin",
            Method::PUT,
            "/api/v1/kernel/flags/lab.legacy/tenant",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(on(&mine(&app, "beta-user").await, "lab.legacy"));
        assert!(!on(&mine(&app, "acme-user").await, "lab.legacy"));

        // Hỏi qua handle cho cùng kết quả.
        let acme_tenant = app.tenant("acme").await.unwrap();
        let beta_tenant = app.tenant("beta").await.unwrap();
        assert!(!flags.enabled(&LEGACY, &acme_tenant).await.unwrap());
        assert!(flags.enabled(&LEGACY, &beta_tenant).await.unwrap());

        // Mỗi thay đổi ghi event cùng transaction: ghi đè ở khách của nó, rollout dưới khách nền tảng.
        assert_eq!(
            events(&acme_tenant).await,
            ["kernel.tenant_feature_flag_changed", "kernel.tenant_feature_flag_changed"]
        );
        assert_eq!(events(&beta_tenant).await, ["kernel.tenant_feature_flag_changed"]);
        assert_eq!(
            events(&app.default_tenant()).await,
            ["kernel.feature_flag_changed", "kernel.feature_flag_changed"]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rollout_theo_phan_tram_on_dinh_va_chi_mo_rong() {
    TestDatabase::run(async |test| {
        let (app, flags) = app(test).await;
        let beta = app.tenant("beta").await.unwrap().id();
        let users: Vec<Uuid> = (0..1000u128).map(|n| Uuid::from_u128(n + 1_000)).collect();
        let set = async |percent: u8| {
            let (status, body) = call(
                &app,
                PLATFORM,
                Method::PUT,
                "/api/v1/kernel/flags/lab.beta",
                Some(json!({"rollout_percent": percent})),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["data"]["rollout_percent"], percent);
        };
        let enabled = async || {
            let mut on = Vec::new();
            for user in &users {
                on.push(flags.enabled(&BETA, FlagSubject::user(beta, *user)).await.unwrap());
            }
            on
        };
        set(30).await;
        let at_30 = enabled().await;
        let count = at_30.iter().filter(|on| **on).count();
        assert!((230..=370).contains(&count), "khoảng 30% của 1000: {count}");
        // Cùng người luôn cùng kết quả.
        assert_eq!(enabled().await, at_30);
        set(60).await;
        let at_60 = enabled().await;
        assert!(
            at_30.iter().zip(&at_60).all(|(before, after)| !before || *after),
            "tăng phần trăm không tắt ai"
        );
        assert!(at_60.iter().filter(|on| **on).count() > count);
        set(0).await;
        assert!(enabled().await.iter().all(|on| !on));
        set(100).await;
        assert!(enabled().await.iter().all(|on| *on));

        // Bỏ cả hai phần: dòng toàn hệ thống mất, về mặc định đã khai.
        let (status, body) = call(
            &app,
            PLATFORM,
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta",
            Some(json!({"enabled": null, "rollout_percent": null})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(enabled().await.iter().all(|on| !on));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhan_su_nen_tang_dat_rollout_va_loi_ro() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Quản trị khách có permission `rollout` vẫn không phải nhân sự nền tảng.
        let (status, body) = call(
            &app,
            "acme-admin",
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "tenant_platform_only");
        let (status, body) = call(
            &app,
            "beta-admin",
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "permission_denied");
        // Người dùng thường không quản lý được flag, nhưng đọc được flag của mình.
        let (status, _) = call(
            &app,
            "acme-user",
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta/tenant",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(&app, "acme-user", Method::GET, "/api/v1/kernel/flags", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(mine(&app, "acme-user").await.len(), 2);

        let (status, body) = call(
            &app,
            "acme-admin",
            Method::PUT,
            "/api/v1/kernel/flags/lab.nope/tenant",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "feature_flag_not_found");
        let (status, body) = call(
            &app,
            PLATFORM,
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta",
            Some(json!({"rollout_percent": 101})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, _) = call(
            &app,
            PLATFORM,
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta",
            Some(json!({"rollout": 5})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "trường lạ bị từ chối");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_dung_chung_service() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let admin = app.mcp("acme-admin").await.unwrap();
        let set = admin
            .call_tool(tool(
                "kernel.set_tenant_feature_flag",
                json!({"key": "lab.beta", "enabled": true}),
            ))
            .await
            .unwrap();
        assert_eq!(set.structured_content.unwrap()["data"]["tenant_override"], true);
        let listed = admin
            .call_tool(tool("kernel.list_feature_flags", json!({"order": "asc"})))
            .await
            .unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0]["key"], "lab.beta");
        assert!(listed["pagination"].is_object(), "{listed}");
        // Quản trị khách không đặt được rollout toàn hệ thống qua MCP.
        let refused = admin
            .call_tool(tool(
                "kernel.set_feature_flag_rollout",
                json!({"key": "lab.beta", "enabled": true}),
            ))
            .await
            .unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "tenant_platform_only");
        admin.cancel().await.unwrap();

        let user = app.mcp("acme-user").await.unwrap();
        let listed = user
            .call_tool(tool("kernel.list_my_feature_flags", json!({"order": "asc"})))
            .await
            .unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0], json!({"key": "lab.beta", "enabled": true}));
        user.cancel().await.unwrap();
        assert!(on(&mine(&app, "acme-user").await, "lab.beta"));
        assert!(!on(&mine(&app, "beta-user").await, "lab.beta"));

        let platform = app.mcp(PLATFORM).await.unwrap();
        let set = platform
            .call_tool(tool(
                "kernel.set_feature_flag_rollout",
                json!({"key": "lab.beta", "rollout_percent": 100}),
            ))
            .await
            .unwrap();
        assert_eq!(set.structured_content.unwrap()["data"]["rollout_percent"], 100);
        platform.cancel().await.unwrap();
        assert!(on(&mine(&app, "beta-user").await, "lab.beta"));

        // Bỏ ghi đè qua MCP: acme theo rollout 100% (vẫn bật), ghi đè hết.
        let admin = app.mcp("acme-admin").await.unwrap();
        let removed = admin
            .call_tool(tool("kernel.remove_tenant_feature_flag", json!({"key": "lab.beta"})))
            .await
            .unwrap();
        assert_eq!(removed.structured_content.unwrap()["data"]["tenant_override"], Value::Null);
        admin.cancel().await.unwrap();
        assert!(on(&mine(&app, "acme-user").await, "lab.beta"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ghi_de_dong_thoi_ra_mot_dong() {
    TestDatabase::run(async |test| {
        let (app, flags) = app(test).await;
        let app = Arc::new(app);
        let attempts: Vec<_> = (0..6)
            .map(|n| {
                let app = app.clone();
                tokio::spawn(async move {
                    call(
                        &app,
                        "acme-admin",
                        Method::PUT,
                        "/api/v1/kernel/flags/lab.beta/tenant",
                        Some(json!({"enabled": n % 2 == 0})),
                    )
                    .await
                    .0
                })
            })
            .collect();
        for attempt in attempts {
            assert_eq!(attempt.await.unwrap(), StatusCode::OK);
        }
        let acme = app.tenant("acme").await.unwrap();
        let rows = acme
            .db()
            .read()
            .sql("SELECT key FROM kernel_tenant_flags WHERE tenant_id = :tenant")
            .all::<(String,)>()
            .await
            .unwrap();
        assert_eq!(rows, [("lab.beta".to_owned(),)]);
        // Cache đã xoá sau mỗi lần ghi: kết quả khớp dòng cuối cùng.
        let (_, listed) = call(&app, "acme-admin", Method::GET, "/api/v1/kernel/flags", None).await;
        let beta_flag = listed["data"].as_array().unwrap().iter().find(|f| f["key"] == "lab.beta");
        let stored = beta_flag.unwrap()["tenant_override"].as_bool().unwrap();
        assert_eq!(flags.enabled(&BETA, &acme).await.unwrap(), stored);
    })
    .await
    .unwrap();
}

/// Nhân sự nền tảng vào khách `acme` bằng header `Autoxide-Tenant`: không đặt được rollout toàn hệ thống từ trong khách
/// (403 `tenant_platform_only`, không ghi gì), ghi đè được flag của ĐÚNG khách đã vào (event ở khách đó mang người làm
/// là nhân sự), khách khác và khách nền tảng không đổi. Ghi đè là của cả khách: `kernel.flags.manage` chỉ giữ ở một
/// nhánh, hay dưới rào của nhánh, bị 403 `org_out_of_scope`, qua cả REST lẫn MCP.
#[tokio::test]
async fn nhan_su_vao_khach_va_ghi_de_can_quyen_o_nut_goc() {
    use autoxide_kernel::access::{Grant, Principal, Scope};
    use autoxide_kernel::tenancy::OrgId;
    TestDatabase::run(async |test| {
        let branch = OrgId::from_uuid(Uuid::now_v7());
        let manage = "kernel.flags.manage".to_owned();
        let app = TestApp::builder(test)
            .module(Lab { flags: Arc::new(OnceLock::new()), declared: vec![BETA, LEGACY] })
            .tenant("acme")
            .tenant("beta")
            .user(
                "ops",
                6,
                &[
                    "kernel.tenants.operate",
                    "kernel.flags.rollout",
                    "kernel.flags.manage",
                    "kernel.flags.read",
                ],
            )
            .user_in("acme", "acme-user", 3, &[])
            .user_in("beta", "beta-user", 5, &[])
            .principal(
                "branch",
                Principal::with_grants(
                    Uuid::from_u128(7),
                    [(manage.clone(), Grant::new(branch, Scope::Tenant))],
                ),
            )
            .principal("fenced", Principal::new(Uuid::from_u128(8), [manage]).with_fence(branch))
            .build()
            .await
            .unwrap();
        let (acme, platform) = (app.tenant("acme").await.unwrap(), app.default_tenant());
        let entered = |method: Method, path: &str, body: Option<Value>| {
            let mut request =
                app.request(method, path).token("ops").header("autoxide-tenant", "acme");
            if let Some(body) = body {
                request = request.json(body);
            }
            async move {
                let answer = request.send().await.unwrap();
                let status = answer.status_code();
                (status, serde_json::from_str::<Value>(&answer.text()).unwrap_or(Value::Null))
            }
        };

        let (status, body) =
            entered(Method::PUT, "/api/v1/kernel/flags/lab.beta", Some(json!({"enabled": true})))
                .await;
        assert_eq!(
            (status, body["code"].clone()),
            (StatusCode::FORBIDDEN, json!("tenant_platform_only"))
        );
        assert!(events(&platform).await.is_empty(), "rollout bị từ chối không ghi gì");
        assert!(!on(&mine(&app, "beta-user").await, "lab.beta"));

        let (status, body) = entered(
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta/tenant",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["tenant_override"], true);
        assert!(on(&mine(&app, "acme-user").await, "lab.beta"));
        assert!(!on(&mine(&app, "beta-user").await, "lab.beta"));
        assert_eq!(events(&acme).await, ["kernel.tenant_feature_flag_changed"]);
        let actors =
            super::tenant_exports::actors(&acme, "kernel.tenant_feature_flag_changed").await;
        assert_eq!(actors, [Some(Uuid::from_u128(6))]);
        let (status, body) = call(&app, "ops", Method::GET, "/api/v1/kernel/flags", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let own = body["data"].as_array().unwrap().iter().find(|flag| flag["key"] == "lab.beta");
        assert_eq!(own.unwrap()["tenant_override"], Value::Null, "khách nền tảng không có ghi đè");

        // Qua MCP cùng kết quả: rollout bị từ chối, bỏ ghi đè ở khách đã vào.
        let client = app.mcp("ops").await.unwrap().with_header("autoxide-tenant", "acme");
        let refused = client
            .call_tool(tool(
                "kernel.set_feature_flag_rollout",
                json!({"key": "lab.beta", "enabled": true}),
            ))
            .await
            .unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "tenant_platform_only");
        client
            .call_tool(tool("kernel.remove_tenant_feature_flag", json!({"key": "lab.beta"})))
            .await
            .unwrap();
        client.cancel().await.unwrap();
        assert!(!on(&mine(&app, "acme-user").await, "lab.beta"));

        // Không vào khách nào: rollout toàn hệ thống được.
        let (status, body) = call(
            &app,
            "ops",
            Method::PUT,
            "/api/v1/kernel/flags/lab.beta",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let before = events(&platform).await.len();
        for who in ["branch", "fenced"] {
            for method in [Method::PUT, Method::DELETE] {
                let body = (method == Method::PUT).then(|| json!({"enabled": false}));
                let (status, answer) =
                    call(&app, who, method, "/api/v1/kernel/flags/lab.beta/tenant", body).await;
                assert_eq!(
                    (status, answer["code"].clone()),
                    (StatusCode::FORBIDDEN, json!("org_out_of_scope")),
                    "{who}: {answer}"
                );
            }
            let client = app.mcp(who).await.unwrap();
            let args = json!({"key": "lab.beta", "enabled": false});
            let refused = client.call_tool(tool("kernel.set_tenant_feature_flag", args)).await;
            assert!(format!("{refused:?}").contains("org_out_of_scope"), "{who}: {refused:?}");
            let args = json!({"key": "lab.beta"});
            let refused = client.call_tool(tool("kernel.remove_tenant_feature_flag", args)).await;
            assert!(format!("{refused:?}").contains("org_out_of_scope"), "{who}: {refused:?}");
            client.cancel().await.unwrap();
        }
        assert_eq!(events(&platform).await.len(), before, "lệnh bị từ chối không ghi gì");
    })
    .await
    .unwrap();
}
