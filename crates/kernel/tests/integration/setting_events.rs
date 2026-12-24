//! Event `kernel.setting_changed`: mang giá trị cũ và mới, KHÔNG bao giờ mang giá trị của cài đặt bí mật — kể cả khi cài
//! đặt đổi khai báo giữa hai bản (thường ↔ bí mật). Hai lần lưu cùng lúc: chuỗi cũ → mới nối nhau. Chạy trên cả SQLite và
//! Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::{SettingChanged, TenantSetting};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait, Order, Query};
use serde_json::{Value, json};

const PLAIN: TenantSetting = TenantSetting::new("tone.plain", "A plain setting.");
const HIDDEN: TenantSetting = TenantSetting::new("tone.hidden", "A secret setting.").secret();

struct Tone;

impl Module for Tone {
    fn manifest(&self) -> Manifest {
        Manifest::new("tone", "").tenant_settings([PLAIN, HIDDEN])
    }
}

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .module(Tone)
        .user("admin", 1, &["kernel.settings.manage"])
        .build()
        .await
        .unwrap()
}

async fn put(app: &TestApp, setting: &TenantSetting, value: Option<&str>) {
    let uri = format!("/api/v1/kernel/settings/{}", setting.name());
    let answer = match value {
        Some(value) => app.request(Method::PUT, &uri).json(json!({"value": value})),
        None => app.request(Method::DELETE, &uri),
    };
    let status = answer.token("admin").send().await.unwrap().status_code();
    assert!(status.is_success(), "{status}");
}

/// Payload mọi event `kernel.setting_changed`, cũ trước.
async fn payloads(app: &TestApp) -> Vec<Value> {
    let select = Query::select()
        .column(Alias::new("payload"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("name")).eq("kernel.setting_changed"))
        .order_by(Alias::new("id"), Order::Asc)
        .to_owned();
    let rows = app.database().write().query_all(&select).await.unwrap();
    // Cột chữ trên cả hai database.
    let payload = |row: &sea_orm::QueryResult| row.try_get::<String>("", "payload").unwrap();
    rows.iter().map(|row| serde_json::from_str(&payload(row)).unwrap()).collect()
}

/// Sửa thẳng dòng đã lưu, như bản cũ của module (khai khác) từng ghi.
async fn stored_as(app: &TestApp, setting: &TenantSetting, value: &str, secret: bool) {
    let update = Query::update()
        .table(Alias::new("kernel_tenant_settings"))
        .value(Alias::new("value"), value)
        .value(Alias::new("secret"), secret)
        .and_where(Expr::col(Alias::new("name")).eq(setting.name()))
        .to_owned();
    let done = app.database().write().execute(&update).await.unwrap();
    assert_eq!(done.rows_affected(), 1);
}

#[tokio::test]
async fn event_mang_gia_tri_cu_va_moi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        put(&app, &PLAIN, Some("one")).await;
        put(&app, &PLAIN, Some("two")).await;
        put(&app, &PLAIN, None).await;
        // Gỡ thứ không đặt: không có gì đổi, không event.
        put(&app, &PLAIN, None).await;
        let name = PLAIN.name();
        assert_eq!(
            payloads(&app).await,
            [
                json!({"name": name, "set": true, "secret": false, "after": "one"}),
                json!({"name": name, "set": true, "secret": false, "before": "one", "after": "two"}),
                json!({"name": name, "set": false, "secret": false, "before": "two"}),
            ]
        );
        // Module đọc payload bằng kiểu công khai.
        let read: SettingChanged =
            serde_json::from_value(payloads(&app).await[1].clone()).unwrap();
        assert_eq!((read.before.as_deref(), read.after.as_deref()), (Some("one"), Some("two")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn event_khong_bao_gio_mang_gia_tri_bi_mat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        put(&app, &HIDDEN, Some("s3cret-a")).await;
        put(&app, &HIDDEN, Some("s3cret-b")).await;
        put(&app, &HIDDEN, None).await;
        // Cài đặt nay khai bí mật, dòng cũ còn chữ trơn (bản trước khai thường).
        put(&app, &HIDDEN, Some("s3cret-c")).await;
        stored_as(&app, &HIDDEN, "s3cret-d", false).await;
        put(&app, &HIDDEN, Some("s3cret-e")).await;
        // Cài đặt nay khai thường, dòng cũ đã niêm phong (bản trước khai bí mật).
        put(&app, &PLAIN, Some("x")).await;
        stored_as(&app, &PLAIN, "sealed:s3cret-f", true).await;
        put(&app, &PLAIN, Some("s3cret-g")).await;
        let payloads = payloads(&app).await;
        assert_eq!(payloads.len(), 7);
        for payload in &payloads {
            assert!(!payload.to_string().contains("s3cret"), "{payload}");
        }
        assert_eq!(payloads[6]["secret"], true);
        assert_eq!(payloads[2], json!({"name": HIDDEN.name(), "set": false, "secret": true}));
    })
    .await
    .unwrap();
}

// Hai lần lưu cùng lúc: mỗi event nêu đúng giá trị mà lần lưu đó thay (khoá cài đặt của khách), nên các event xếp thành
// một chuỗi: `before` của mỗi event là `after` của đúng một event khác.
#[tokio::test]
async fn hai_lan_luu_cung_luc_noi_thanh_chuoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        put(&app, &PLAIN, Some("start")).await;
        for round in 0..5 {
            let (left, right) = (format!("left-{round}"), format!("right-{round}"));
            tokio::join!(put(&app, &PLAIN, Some(&left)), put(&app, &PLAIN, Some(&right)));
        }
        let payloads = payloads(&app).await;
        let mut befores: Vec<&str> =
            payloads.iter().filter_map(|payload| payload["before"].as_str()).collect();
        assert_eq!(befores.len(), 10);
        befores.sort_unstable();
        befores.dedup();
        assert_eq!(befores.len(), 10, "hai lần lưu cùng thay một giá trị: {payloads:?}");
        let answer = app.get("/api/v1/kernel/settings?limit=200").token("admin").send().await;
        assert_eq!(answer.unwrap().status_code(), StatusCode::OK);
    })
    .await
    .unwrap();
}
