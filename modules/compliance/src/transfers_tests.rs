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

/// Bên xử lý module giả khai: đổi được giữa các bước của test. Khách `shop` có thêm một bên riêng; bật `1` thì module
/// lỗi khi hỏi bên của `shop`.
#[derive(Clone, Default)]
pub(crate) struct Vendors(Arc<Mutex<Vec<Processor>>>, Arc<std::sync::atomic::AtomicBool>);

impl Vendors {
    /// Đổi danh sách bên xử lý module giả khai.
    pub(crate) fn set(&self, list: Vec<Processor>) {
        *self.0.lock().unwrap() = list;
    }
}

#[autoxide_kernel::async_trait]
impl DataProcessors for Vendors {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        let mut all = self.0.lock().unwrap().clone();
        if tenant.slug() == "shop" {
            if self.1.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::internal("the vendor module is down for shop"));
            }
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

pub(crate) fn ai() -> Processor {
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

pub(crate) async fn app(test: &TestDatabase, vendors: &Vendors) -> TestApp {
    TestApp::builder(test)
        .user("admin", 1, PRIVACY)
        .user("reader", 2, &["compliance.privacy.read"])
        .user("alice", 3, &[])
        .tenant("shop")
        .user_in("shop", "shop_admin", 4, &[PRIVACY[0], PRIVACY[1], "compliance.policies.manage"])
        .module(crate::module())
        .module(VendorModule(vendors.clone()))
        .build()
        .await
        .unwrap()
}

pub(crate) fn by_key<'a>(listed: &'a Value, key: &str) -> &'a Value {
    listed["data"].as_array().unwrap().iter().find(|item| item["key"] == key).unwrap()
}

#[derive(serde::Serialize)]
struct Snapshot;

impl Job for Snapshot {
    const KIND: &'static str = "compliance.processors_snapshot";
}

pub(crate) async fn snapshot(app: &TestApp) {
    let write_tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    JobQueue::new("compliance")
        .enqueue_database(&write_tx, &Snapshot, EnqueueOptions::default())
        .await
        .unwrap();
    write_tx.commit().await.unwrap();
    run_jobs(app).await;
}

pub(crate) async fn rows(app: &TestApp) -> Vec<processor::Model> {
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
        // Chưa chụp lần nào: chưa có hạn (không tính trôi theo bây giờ); doctor vẫn nêu.
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        assert!(by_key(&listed, "vendor.ai")["filing_due_at"].is_null(), "{listed}");
        snapshot(&app).await;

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
        // Thấy ở lần chụp đầu của khách: lần chuyển đầu không biết.
        assert_eq!(found["first_transfer_unknown"], true, "{found}");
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

pub(crate) fn at(raw: &str) -> autoxide_kernel::time::Timestamp {
    raw.parse().unwrap()
}

#[tokio::test]
async fn quy_tac_that_cua_goi_vn_theo_ba_moc() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai()];
        let app = app(test, &vendors).await;
        let rules = app.api::<dyn crate::api::ComplianceRules>().unwrap();
        let tenant = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        // Trước 01/01/2026 (Luật 91/2025 chưa hiệu lực): không có nghĩa vụ.
        let before = rules
            .effective(tenant, "privacy.cross_border", at("2025-12-31T00:00:00Z"))
            .await
            .unwrap();
        assert!(before.is_none());
        // Giữa năm 2026: bản 1 (cơ quan trả kết quả 15 ngày); sau 15/11/2026 (NĐ 392/2026): bản 2 (11 ngày làm việc).
        let middle = rules
            .effective(tenant, "privacy.cross_border", at("2026-06-01T00:00:00Z"))
            .await
            .unwrap()
            .unwrap();
        let after = rules
            .effective(tenant, "privacy.cross_border", at("2026-11-20T00:00:00Z"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((middle.version, middle.body["review_working_days"].as_i64()), (1, Some(15)));
        assert_eq!((after.version, after.body["review_working_days"].as_i64()), (2, Some(11)));
        for rule in [&middle, &after] {
            assert_eq!(
                (rule.body["filing_days"].as_i64(), rule.body["update_months"].as_i64()),
                (Some(60), Some(6))
            );
        }

        // Hạn qua API theo quy tắc đang hiệu lực: lần đầu thấy + 60 ngày.
        snapshot(&app).await;
        let first_seen = rows(&app).await[0].first_seen_at;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai");
        assert_eq!(
            crate::privacy_tests::at(&found["filing_due_at"]),
            first_seen + autoxide_kernel::time::Duration::from_hours(24 * 60),
            "{found}"
        );
        // Đã nộp; bên đổi sau đó → hạn cập nhật là mốc 6 tháng kể từ lần nộp đầu.
        let submitted = at("2026-01-10T00:00:00Z");
        let (status, _) = call(
            &app,
            "POST",
            "/transfer-filings",
            "admin",
            Some(json!({"kind": "initial", "submitted_at": submitted.to_rfc3339()})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        *vendors.0.lock().unwrap() = vec![ai().country(Some("SG"))];
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai");
        let mut mark = submitted;
        while mark < rows(&app).await[0].changed_at {
            mark = mark.checked_add_months(6).unwrap();
        }
        assert_eq!(crate::privacy_tests::at(&found["filing_due_at"]), mark, "{found}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_bao_gan_voi_ben_nhan_va_lan_chuyen_dau() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai(), storage()];
        let app = app(test, &vendors).await;
        snapshot(&app).await;

        // Đè nước module đã biết (`US`) phải có ghi chú.
        let (status, problem) =
            call(&app, "PUT", "/processors/vendor.ai", "admin", Some(json!({"country": "VN"})))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "note", "{problem}");
        let body = json!({"country": "VN", "note": "The contract keeps processing in Vietnam."});
        let (status, declared) =
            call(&app, "PUT", "/processors/vendor.ai", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{declared}");
        assert_eq!(declared["data"]["abroad"], false);
        let doctor = || async {
            app.modules()
                .checks()
                .into_iter()
                .find(|(module, check)| *module == "compliance" && check.name == "cross_border")
                .unwrap()
                .1
                .run()
                .await
        };
        let finding = doctor().await;
        assert!(
            finding.message.contains("the tenant declared VN, the module knows US"),
            "{finding:?}"
        );

        // Khai nước cho kho chưa biết nước; rồi module đổi kho (sang nơi khác): khai báo cũ không che bên mới.
        let (status, _) = call(
            &app,
            "PUT",
            "/processors/vendor.storage",
            "admin",
            Some(json!({"country": "VN"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        *vendors.0.lock().unwrap() = vec![ai(), storage().country(Some("US"))];
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.storage");
        assert_eq!(
            (
                found["abroad"].as_bool(),
                found["declaration_stale"].as_bool(),
                found["stale_reason"].as_str()
            ),
            (Some(true), Some(true), Some("processor_changed")),
            "{found}"
        );
        assert!(found["declared_country"].is_null(), "{found}");
        let finding = doctor().await;
        assert_eq!(finding.status, Status::Warning, "{finding:?}");
        assert!(
            finding.message.contains("s3.example: the declaration no longer applies"),
            "{finding:?}"
        );

        // Lần chuyển đầu khách khai: hạn tính từ đó (có thể đã quá); ở tương lai thì 422.
        let future = (autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(24))
        .to_rfc3339();
        let (status, problem) = call(
            &app,
            "PUT",
            "/processors/vendor.storage",
            "admin",
            Some(json!({"first_transfer_at": future})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let first = at("2026-02-01T00:00:00Z");
        let (status, declared) = call(
            &app,
            "PUT",
            "/processors/vendor.storage",
            "admin",
            Some(json!({"first_transfer_at": first.to_rfc3339()})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{declared}");
        let found = &declared["data"];
        assert_eq!(found["first_transfer_unknown"], false, "{found}");
        assert_eq!(
            crate::privacy_tests::at(&found["filing_due_at"]),
            first + autoxide_kernel::time::Duration::from_hours(24 * 60)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_khach_khong_lan_va_doctor_khong_bi_mot_khach_che() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai()];
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        let keys =
            |rows: Vec<processor::Model>| rows.into_iter().map(|row| row.key).collect::<Vec<_>>();
        assert_eq!(keys(rows(&app).await), ["vendor.ai"]);
        let shop = app.tenant("shop").await.unwrap();
        let of_shop = shop
            .db()
            .read()
            .find::<processor::Model>()
            .order_asc(processor::Model::KEY)
            .all()
            .await
            .unwrap();
        assert_eq!(keys(of_shop), ["vendor.ai", "vendor.shop_only"]);

        // Module lỗi với `shop`: doctor vẫn nêu khách mặc định, báo lỗi của `shop`.
        vendors.1.store(true, std::sync::atomic::Ordering::SeqCst);
        let finding = app
            .modules()
            .checks()
            .into_iter()
            .find(|(module, check)| *module == "compliance" && check.name == "cross_border")
            .unwrap()
            .1
            .run()
            .await;
        assert_eq!(finding.status, Status::Failed, "{finding:?}");
        assert!(finding.message.contains("the vendor module is down for shop"), "{finding:?}");
        assert!(finding.message.contains("api.example.com (US"), "{finding:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lan_chuyen_dau_khong_biet_chi_khi_ben_co_tu_truoc() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        // Lần chụp đầu của khách khi chưa có bên nào: module `vendor` đã khai (rỗng) — ghi nhận.
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        // Khách cấu hình nhà cung cấp sau đó: lần chuyển đầu ≈ lần thấy đầu, không phải "không biết".
        *vendors.0.lock().unwrap() = vec![ai()];
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai");
        assert_eq!(found["first_transfer_unknown"], false, "{found}");
        assert!(found["filing_due_at"].is_string(), "{found}");

        // Module mới khai bên xử lý sau nâng cấp (chưa có trong lần chụp nào của khách): bên đó có thể đã nhận dữ liệu
        // từ lâu → "không biết".
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .delete::<crate::entity::source::Model>()
            .filter(crate::entity::source::Model::MODULE.eq("vendor".to_owned()))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        *vendors.0.lock().unwrap() = vec![ai(), storage()];
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        assert_eq!(by_key(&listed, "vendor.storage")["first_transfer_unknown"], true, "{listed}");
        assert_eq!(by_key(&listed, "vendor.ai")["first_transfer_unknown"], false, "{listed}");

        // Bên trong nước chuyển ra nước ngoài: hạn tính từ lần chụp thấy nó ra nước ngoài.
        *vendors.0.lock().unwrap() = vec![ai(), storage(), sms()];
        snapshot(&app).await;
        *vendors.0.lock().unwrap() = vec![ai(), storage(), sms().country(Some("SG"))];
        snapshot(&app).await;
        let row = rows(&app).await.into_iter().find(|row| row.key == "vendor.sms").unwrap();
        let since = row.abroad_since.expect("abroad since the last snapshot");
        assert!(since > row.first_seen_at);
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.sms");
        assert_eq!(found["first_transfer_unknown"], false, "{found}");
        assert_eq!(
            crate::privacy_tests::at(&found["filing_due_at"]),
            since + autoxide_kernel::time::Duration::from_hours(24 * 60)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_bao_tung_ben_va_cach_ly_khai_bao_ho_so() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai(), storage()];
        let app = app(test, &vendors).await;
        // Khai hai bên: khai bên sau không xoá khai báo bên trước.
        let note = json!({"country": "VN", "note": "Processing stays in Vietnam by contract."});
        let (status, _) = call(&app, "PUT", "/processors/vendor.ai", "admin", Some(note)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) =
            call(&app, "PUT", "/processors/vendor.storage", "admin", Some(json!({"country": "VN"}))).await;
        assert_eq!(status, StatusCode::OK);
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        for key in ["vendor.ai", "vendor.storage"] {
            assert_eq!(by_key(&listed, key)["declared_country"], "VN", "{listed}");
        }
        let submitted = autoxide_kernel::time::Timestamp::now().to_rfc3339();
        let (status, _) = call(
            &app,
            "POST",
            "/transfer-filings",
            "admin",
            Some(json!({"kind": "initial", "submitted_at": submitted, "processor_keys": ["vendor.ai"]})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        // Khách `shop`: không thấy khai báo hay hồ sơ của khách mặc định.
        let shop = app
            .request(autoxide_testkit::http::Method::GET, "/api/v1/compliance/processors")
            .token("shop_admin")
            .send()
            .await
            .unwrap()
            .json();
        for key in ["vendor.ai", "vendor.storage"] {
            let found = by_key(&shop, key);
            assert!(found["declared_country"].is_null(), "{found}");
            assert_eq!(found["filed"], false, "{found}");
        }
        let filings = app
            .request(autoxide_testkit::http::Method::GET, "/api/v1/compliance/transfer-filings")
            .token("shop_admin")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(filings["data"].as_array().unwrap().len(), 0, "{filings}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_bao_tam_khong_lam_moi_han_hay_xoa_canh_bao() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![storage()];
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let before = by_key(&listed, "vendor.storage").clone();
        assert_eq!(before["first_transfer_unknown"], true, "{before}");
        // Khai tạm "trong nước" một ngày, rồi bỏ khai báo: cảnh báo và hạn như cũ.
        let (status, _) = call(
            &app,
            "PUT",
            "/processors/vendor.storage",
            "admin",
            Some(json!({"country": "VN"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        snapshot(&app).await;
        let (status, _) =
            call(&app, "PUT", "/processors/vendor.storage", "admin", Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK);
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let after = by_key(&listed, "vendor.storage");
        assert_eq!(after["first_transfer_unknown"], true, "{after}");
        assert_eq!(after["filing_due_at"], before["filing_due_at"], "{after}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doctor_theo_quy_tac_tung_khach_va_nhac_dich_vu_nguoi_van_hanh() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai()];
        let app = app(test, &vendors).await;
        // `shop` theo một vùng pháp lý không có quy tắc chuyển ra nước ngoài, và đè nước mà module biết.
        let set = |uri: &'static str, body: Value| {
            app.request(autoxide_testkit::http::Method::PUT, &format!("/api/v1/compliance{uri}"))
                .token("shop_admin")
                .json(body)
                .send()
        };
        let answer = set("/policies/jurisdiction", json!({"value": "xx"})).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        let declared = json!({"country": "VN", "note": "Hosted locally."});
        let answer = set("/processors/vendor.shop_only", declared).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        let finding = app
            .modules()
            .checks()
            .into_iter()
            .find(|(module, check)| *module == "compliance" && check.name == "cross_border")
            .unwrap()
            .1
            .run()
            .await;
        assert_eq!(finding.status, Status::Warning, "{finding:?}");
        let lines: Vec<&str> = finding.message.split(" | ").collect();
        let default = lines.iter().find(|line| line.contains("api.example.com (US")).unwrap();
        assert!(default.contains("within 60 days") && default.contains("Form 09"), "{default}");
        let shop = lines.iter().find(|line| line.contains("shop.example")).unwrap();
        assert!(shop.contains("the law of its jurisdiction asks for"), "{shop}");
        assert!(shop.contains("the tenant declared VN, the module knows SG"), "{shop}");
        assert!(finding.hint.unwrap_or_default().contains("operator's own services"));
    })
    .await
    .unwrap();
}

/// Đặt lùi các mốc của bên `key` (như bản chụp đã thấy nó từ `since`).
pub(crate) async fn seen_since(app: &TestApp, key: &str, since: autoxide_kernel::time::Timestamp) {
    let write = app.default_tenant().db().begin_write().await.unwrap();
    write
        .update::<processor::Model>()
        .set(processor::Model::FIRST_SEEN_AT, since)
        .set(processor::Model::ABROAD_SINCE, Some(since))
        .filter(processor::Model::KEY.eq(key.to_owned()))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

pub(crate) async fn doctor(app: &TestApp) -> autoxide_kernel::unstable::doctor::Finding {
    app.modules()
        .checks()
        .into_iter()
        .find(|(module, check)| *module == "compliance" && check.name == "cross_border")
        .unwrap()
        .1
        .run()
        .await
}

#[tokio::test]
async fn lan_chuyen_dau_khai_muon_khong_lui_han() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai()];
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        let since = at("2026-01-01T00:00:00Z");
        seen_since(&app, "vendor.ai", since).await;
        let yesterday = (autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(24))
        .to_rfc3339();
        // Khai lần chuyển đầu muộn hơn lúc sổ thấy: phải có ghi chú.
        let body = json!({"first_transfer_at": yesterday});
        let (status, problem) =
            call(&app, "PUT", "/processors/vendor.ai", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "note", "{problem}");
        let body =
            json!({"first_transfer_at": yesterday, "note": "We think nothing went out before."});
        let (status, declared) =
            call(&app, "PUT", "/processors/vendor.ai", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{declared}");
        let found = &declared["data"];
        // Hạn vẫn tính từ mốc sớm hơn; cờ "không biết" giữ; doctor nêu.
        assert_eq!(
            crate::privacy_tests::at(&found["filing_due_at"]),
            since + autoxide_kernel::time::Duration::from_hours(24 * 60),
            "{found}"
        );
        assert_eq!(
            (found["first_transfer_late"].as_bool(), found["first_transfer_unknown"].as_bool()),
            (Some(true), Some(true)),
            "{found}"
        );
        let finding = doctor(&app).await;
        assert!(
            finding.message.contains("later than when the register first saw it abroad"),
            "{finding:?}"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ben_da_thoi_chua_nop_van_trong_so_va_doi_khoa_ke_thua() {
    TestDatabase::run(async |test| {
        let vendors = Vendors::default();
        *vendors.0.lock().unwrap() = vec![ai()];
        let app = app(test, &vendors).await;
        snapshot(&app).await;
        let since = at("2026-01-01T00:00:00Z");
        seen_since(&app, "vendor.ai", since).await;

        // Cùng bên nhận dưới khoá mới (xoá rồi tạo lại địa chỉ): kế thừa mốc cũ, hạn không mới đi.
        let again = Processor::new("vendor.ai_again", "api.example.com", ProcessorService::Ai)
            .data([data_kind::FREE_TEXT])
            .country(Some("US"));
        *vendors.0.lock().unwrap() = vec![again];
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai_again");
        assert_eq!(crate::privacy_tests::at(&found["first_seen_at"]), since, "{found}");
        assert_eq!(
            crate::privacy_tests::at(&found["filing_due_at"]),
            since + autoxide_kernel::time::Duration::from_hours(24 * 60),
            "{found}"
        );
        assert!(
            listed["data"].as_array().unwrap().iter().all(|item| item["key"] != "vendor.ai"),
            "the old key is carried by the new one: {listed}"
        );

        // Thôi gửi hẳn: bên đã ra nước ngoài mà chưa nộp vẫn trong sổ và doctor.
        *vendors.0.lock().unwrap() = vec![];
        snapshot(&app).await;
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        let found = by_key(&listed, "vendor.ai_again");
        assert!(found["removed_at"].is_string(), "{found}");
        assert_eq!((found["abroad"].as_bool(), found["filed"].as_bool()), (Some(true), Some(false)));
        let finding = doctor(&app).await;
        assert!(finding.message.contains("transferred, not filed"), "{finding:?}");
        // Ghi hồ sơ nêu nó: hết nằm trong sổ.
        let submitted = autoxide_kernel::time::Timestamp::now().to_rfc3339();
        let filing = json!({"kind": "initial", "submitted_at": submitted, "processor_keys": ["vendor.ai_again"]});
        let (status, _) = call(&app, "POST", "/transfer-filings", "admin", Some(filing)).await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, listed) = call(&app, "GET", "/processors", "reader", None).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
    })
    .await
    .unwrap();
}
