//! Xuất danh sách (`POST /kernel/exports`) hỏng giữa chừng (nguồn lỗi ở trang thứ hai): không để lại file CSV cụt trong
//! nơi lưu (rà core K4) — job không ghi `file` nên job dọn file hết hạn không bao giờ thấy nó, file nằm mãi.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::list_exports::{ExportInfo, ExportPage, ExportQuery, ExportSource};
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde_json::json;

const READ: Permission = Permission::new("probe.read", "Read probes.");

/// Trang đầu có một dòng và con trỏ; trang sau lỗi.
struct Broken;

#[async_trait::async_trait]
impl ExportSource for Broken {
    fn info(&self) -> ExportInfo {
        ExportInfo::new("probe.list_items", "probe-items", vec!["id"])
    }

    fn permission(&self) -> Permission {
        READ
    }

    async fn page(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: &ExportQuery,
        cursor: Option<String>,
    ) -> Result<ExportPage, Error> {
        match cursor {
            None => ExportPage::from_json(&[json!({"id": "a"})], &["id"], Some("2".to_owned())),
            Some(_) => Err(Error::internal("the source broke")),
        }
    }
}

struct Probe(Arc<MemoryStorage>);

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn Storage>(self.0.clone())?;
        context.contribute::<dyn ExportSource>(Arc::new(Broken))
    }
}

#[tokio::test]
async fn xuat_hong_giua_chung_khong_de_file_cut() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let app = TestApp::builder(test)
            .user("ada", 1, &["probe.read"])
            .module(Probe(storage.clone()))
            .build()
            .await
            .unwrap();
        let queued = app
            .post("/api/v1/kernel/exports")
            .token("ada")
            .json(json!({"resource": "probe.list_items"}))
            .send()
            .await
            .unwrap();
        assert_eq!(queued.status_code(), StatusCode::CREATED, "{}", queued.text());
        // Job thử tối đa 3 lần; chạy tới khi hết lượt.
        for _ in 0..6 {
            app.run_jobs().await.unwrap();
        }
        let left: Vec<String> =
            storage.keys().await.unwrap().into_iter().filter(|key| key.contains("jobs/")).collect();
        assert!(left.is_empty(), "a cut CSV stays in the storage: {left:?}");
    })
    .await
    .unwrap();
}

/// Người không có permission xuất danh sách nhận 403 trước mọi lỗi kiểm tham số: lỗi 422 liệt kê mọi cột (kể cả khoá
/// trường tự định nghĩa), người ngoài không được thấy (rà core K4 vòng 2).
#[tokio::test]
async fn khong_co_quyen_xuat_khong_thay_ten_cot() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("nobody", 2, &[])
            .module(Probe(Arc::new(MemoryStorage::new())))
            .build()
            .await
            .unwrap();
        let refused = app
            .post("/api/v1/kernel/exports")
            .token("nobody")
            .json(json!({"resource": "probe.list_items", "columns": ["bogus"]}))
            .unchecked()
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
        assert!(!refused.text().contains("may only name columns"), "{}", refused.text());
    })
    .await
    .unwrap();
}
