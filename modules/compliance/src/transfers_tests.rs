//! Test sổ bên xử lý và hồ sơ chuyển dữ liệu ra nước ngoài (G22 mục 5) trên cả SQLite và Postgres: module giả khai
//! bên xử lý theo khách; danh sách, khai báo nước / ngoại lệ, ghi hồ sơ, bản nháp Mẫu 09, bản chụp hằng ngày
//! (`first_seen_at`, `changed_at`, `removed_at`), doctor `compliance.cross_border`, hai khách không lẫn nhau, MCP.

use std::sync::{Arc, Mutex};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::doctor::Status;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::entity::processor;
use crate::tests::{call, run_jobs};

/// Bên xử lý module giả khai: đổi được giữa các bước của test. Khách `shop` có thêm một bên riêng.
#[derive(Clone, Default)]
struct Vendors(Arc<Mutex<Vec<Processor>>>);

#[autoxide_kernel::async_trait]
impl DataProcessors for Vendors {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        let mut all = self.0.lock().unwrap().clone();
        if tenant.slug() == "shop" {
            all.push(
                Processor::new("vendor.shop_only", "shop.example", ProcessorService::Other)
                    .country(Some("SG")),
            );
        }
        Ok(all)
    }
}

struct VendorModule(Vendors);

impl Module for VendorModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("vendor", "Test module that sends personal data out.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn DataProcessors>(Arc::new(self.0.clone()))
    }
}

fn ai() -> Processor {
    Processor::new("vendor.ai", "api.example.com", ProcessorService::Ai)
        .data([data_kind::FREE_TEXT, data_kind::ONLINE_ACTIVITY])
        .subjects(["customers"])
        .country(Some("US"))
}

fn sms() -> Processor {
    Processor::new("vendor.sms", "sms.example.vn", ProcessorService::Sms)
        .data([data_kind::PHONE])
        .country(Some("VN"))
}

fn storage() -> Processor {
    Processor::new("vendor.storage", "s3.example", ProcessorService::Storage)
        .data([data_kind::IMAGE])
}

const PRIVACY: &[&str] = &["compliance.privacy.read", "compliance.privacy.manage"];

async fn app(test: &TestDatabase, vendors: &Vendors) -> TestApp {
    TestApp::builder(test)
        .user("admin", 1, PRIVACY)
        .user("reader", 2, &["compliance.privacy.read"])
        .user("alice", 3, &[])
        .tenant("shop")
        .user_in("shop", "shop_admin", 4, PRIVACY)
        .module(crate::module())
        .module(VendorModule(vendors.clone()))
        .build()
        .await
        .unwrap()
}

fn by_key<'a>(listed: &'a Value, key: &str) -> &'a Value {
    listed["data"].as_array().unwrap().iter().find(|item| item["key"] == key).unwrap()
}

#[derive(serde::Serialize)]
struct Snapshot;

impl Job for Snapshot {
    const KIND: &'static str = "compliance.processors_snapshot";
}

async fn snapshot(app: &TestApp) {
    let write_tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    JobQueue::new("compliance")
        .enqueue_database(&write_tx, &Snapshot, EnqueueOptions::default())
        .await
        .unwrap();
    write_tx.commit().await.unwrap();
    run_jobs(app).await;
}

async fn rows(app: &TestApp) -> Vec<processor::Model> {
    app.default_tenant()
        .db()
        .read()
        .find::<processor::Model>()
        .order_asc(processor::Model::KEY)
        .all()
        .await
        .unwrap()
}

#[tokio::test]
async fn so_ben_xu_ly_khai_bao_va_ho_so() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai(), sms(), storage()];
        let app = app(test, &vendors).await;

        let (status, _) = call(&app, "GET", "/processors", "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, listed) = call(&app, "GET", "/processors", "reader", None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        // Khách mặc định không thấy bên riêng của `shop`.
        assert!(
            listed["data"].as_array().unwrap().iter().all(|item| item["key"] != "vendor.shop_only")
        );
        let found = by_key(&listed, "vendor.ai");
        assert_eq!(
            (found["abroad"].as_bool(), found["filed"].as_bool()),
            (Some(true), Some(false))
        );
        assert!(found["filing_due_at"].is_string(), "{found}");
        let found = by_key(&listed, "vendor.sms");
        assert_eq!(found["abroad"], false);
        assert!(found["filing_due_at"].is_null());
        // Nước chưa biết: coi như nước ngoài (chặt).
        let found = by_key(&listed, "vendor.storage");
        assert_eq!((found["country"].is_null(), found["abroad"].as_bool()), (true, Some(true)));

        // Khai báo: sai nhiều chỗ báo một lần; bên không có thì 404; người chỉ đọc bị chặn.
        let bad = json!({"country": "VNM", "exemption": "nope"});
        let (status, problem) =
            call(&app, "PUT", "/processors/vendor.storage", "admin", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");
        let (status, problem) =
            call(&app, "PUT", "/processors/vendor.gone", "admin", Some(json!({"country": "VN"})))
                .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
        assert_eq!(problem["code"], "compliance.processor_not_found");
        let (status, _) = call(
            &app,
            "PUT",
            "/processors/vendor.storage",
            "reader",
            Some(json!({"country": "VN"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, declared) = call(
            &app,
            "PUT",
            "/processors/vendor.storage",
            "admin",
            Some(json!({"country": "vn"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{declared}");
        assert_eq!(declared["data"]["declared_country"], "VN");
        assert_eq!(declared["data"]["abroad"], false);

        // Bản nháp Mẫu 09: chỉ bên ra nước ngoài, không ngoại lệ; dữ liệu nhạy cảm tách riêng.
        let (status, draft) = call(&app, "GET", "/transfer-assessment", "reader", None).await;
        assert_eq!(status, StatusCode::OK, "{draft}");
        let draft = &draft["data"];
        assert_eq!(draft["home_country"], "VN");
        assert_eq!(draft["recipients"].as_array().unwrap().len(), 1, "{draft}");
        assert_eq!(draft["cases"], json!(["foreign_platform"]));
        assert_eq!(draft["basic_data"], json!(["free_text"]));
        assert_eq!(draft["sensitive_data"], json!(["online_activity"]));
        assert!(draft["filing_due_at"].is_string() && draft["last_filing"].is_null());

        // Ghi hồ sơ: không nêu bên nào thì lấy mọi bên đang cần.
        let future = (autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(48))
        .to_rfc3339();
        let (status, problem) = call(
            &app,
            "POST",
            "/transfer-filings",
            "admin",
            Some(json!({"kind": "later", "submitted_at": future})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");
        let submitted = autoxide_kernel::time::Timestamp::now().to_rfc3339();
        let (status, filed) = call(
            &app,
            "POST",
            "/transfer-filings",
            "admin",
            Some(json!({"kind": "initial", "submitted_at": submitted, "reference": "A05-123"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{filed}");
        assert_eq!(filed["data"]["processor_keys"], json!(["vendor.ai"]));
        let id = filed["data"]["id"].as_str().unwrap();
        let (status, got) =
            call(&app, "GET", &format!("/transfer-filings/{id}"), "reader", None).await;
        assert_eq!((status, &got["data"]["reference"]), (StatusCode::OK, &json!("A05-123")));
        let (status, page) = call(&app, "GET", "/transfer-filings", "reader", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["data"].as_array().unwrap().len(), 1);
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai");
        assert_eq!(
            (found["filed"].as_bool(), found["filing_due_at"].is_null()),
            (Some(true), true)
        );

        // Sổ xử lý gộp bên xử lý.
        let (status, register) = call(&app, "GET", "/processing-register", "reader", None).await;
        assert_eq!(status, StatusCode::OK, "{register}");
        assert_eq!(register["data"]["processors"].as_array().unwrap().len(), 3, "{register}");

        // MCP: cùng service, cùng kết quả.
        let mcp = app.mcp("reader").await.unwrap();
        let result = mcp
            .call_tool(autoxide_testkit::tool("compliance.processors", json!({})))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let structured = result.structured_content.unwrap();
        assert_eq!(structured["data"], listed["data"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_chup_hang_ngay_va_doctor() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai(), sms()];
        let app = app(test, &vendors).await;
        let check = || {
            app.modules()
                .checks()
                .into_iter()
                .find(|(module, check)| *module == "compliance" && check.name == "cross_border")
                .unwrap()
                .1
        };
        let finding = check().run().await;
        assert_eq!(finding.status, Status::Warning, "{finding:?}");
        assert!(finding.message.contains("api.example.com (US"), "{finding:?}");
        // Bên riêng của `shop` cũng được nêu, với khách của nó.
        assert!(finding.message.contains("shop.example (SG"), "{finding:?}");

        snapshot(&app).await;
        let first = rows(&app).await;
        assert_eq!(
            first.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            ["vendor.ai", "vendor.sms"]
        );
        assert!(first.iter().all(|row| row.removed_at.is_none()));
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai");
        assert_eq!(crate::privacy_tests::at(&found["first_seen_at"]), first[0].first_seen_at);

        // Chụp lại không đổi gì thì `changed_at` giữ nguyên.
        snapshot(&app).await;
        let again = rows(&app).await;
        assert_eq!(again[0].first_seen_at, first[0].first_seen_at);
        assert_eq!(again[0].changed_at, first[0].changed_at);

        // Hai khách nộp hồ sơ (khách mặc định ghi cả hai bên); rồi bên AI đổi nước → cần cập nhật.
        let submitted = autoxide_kernel::time::Timestamp::now().to_rfc3339();
        let (status, _) = call(
            &app,
            "POST",
            "/transfer-filings",
            "admin",
            Some(json!({"kind": "initial", "submitted_at": submitted})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let shop_filing = app
            .request(autoxide_testkit::http::Method::POST, "/api/v1/compliance/transfer-filings")
            .token("shop_admin")
            .json(json!({"kind": "initial", "submitted_at": submitted}))
            .send()
            .await
            .unwrap();
        assert_eq!(shop_filing.status_code(), StatusCode::CREATED, "{}", shop_filing.json());
        let finding = check().run().await;
        assert_eq!(finding.status, Status::Ok, "{finding:?}");

        *vendors.0.lock().unwrap() = vec![ai().country(Some("SG"))];
        snapshot(&app).await;
        let changed = rows(&app).await;
        assert!(changed[0].changed_at > first[0].changed_at);
        assert_eq!(changed[0].country.as_deref(), Some("SG"));
        assert_eq!(changed[0].first_seen_at, first[0].first_seen_at);
        // Bên SMS thôi nhận dữ liệu.
        assert!(changed[1].removed_at.is_some());
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai");
        assert_eq!(found["filed"], false, "{found}");
        assert!(found["filing_due_at"].is_string(), "{found}");
        let finding = check().run().await;
        assert_eq!(finding.status, Status::Warning, "{finding:?}");
        assert!(finding.message.contains("api.example.com (SG"), "{finding:?}");

        // Thấy lại bên SMS: không còn `removed_at`.
        *vendors.0.lock().unwrap() = vec![ai().country(Some("SG")), sms()];
        snapshot(&app).await;
        assert!(rows(&app).await[1].removed_at.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_sao_doc_tre_khong_lam_sai_ket_qua_ghi() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai(), storage()];
        let app = app(test, &vendors).await;
        test.freeze_reads(app.database()).await.unwrap();
        // Khai báo trả về bản vừa commit, không phải bản sao đọc đứng yên.
        let (status, declared) = call(
            &app,
            "PUT",
            "/processors/vendor.storage",
            "admin",
            Some(json!({"country": "VN"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{declared}");
        assert_eq!(declared["data"]["abroad"], false, "{declared}");
        // Hồ sơ không nêu bên nào lấy bên cần nộp từ bản mới nhất: bên vừa khai VN không vào.
        let submitted = autoxide_kernel::time::Timestamp::now().to_rfc3339();
        let (status, filed) = call(
            &app,
            "POST",
            "/transfer-filings",
            "admin",
            Some(json!({"kind": "initial", "submitted_at": submitted})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{filed}");
        assert_eq!(filed["data"]["processor_keys"], json!(["vendor.ai"]), "{filed}");
    })
    .await
    .unwrap();
}
