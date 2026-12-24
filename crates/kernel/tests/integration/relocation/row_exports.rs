//! Lượt xuất hàng loạt khi tách khách: file làm trước lượt tách có thể chứa dòng nay thuộc khách mới, nên khách nguồn hết
//! tải được ngay, khách mới không nhận, và job dọn xoá file. Khách không liên quan giữ nguyên.

use super::*;
use autoxide_kernel::access::Permission;
use autoxide_kernel::exports::{ExportColumn, ExportContext, ExportHandler, ExportRow, Exporter};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest, Pagination};
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::MemoryStorage;
use autoxide_testkit::http::StatusCode;
use std::sync::Arc;

const LAB_READ: Permission = Permission::new("lab.read", "Read items.");
const COLUMNS: [ExportColumn; 1] = [ExportColumn::text("name", "Name.")];
const LAB_ITEMS: Exporter = Exporter::new("lab.items", "Items.", LAB_READ, &COLUMNS);

struct Lab;

#[async_trait::async_trait]
impl ExportHandler for Lab {
    async fn page(
        &self,
        _: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, autoxide_kernel::error::Error> {
        let data = vec![ExportRow::new().with("name", "của nhánh bắc")];
        Ok(Page { data, pagination: Pagination::new(page.limit(), None) })
    }
}

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "").permissions([LAB_READ]).exporters([LAB_ITEMS])
    }

    fn start(
        &mut self,
        context: &mut StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.export_handler(&LAB_ITEMS, Arc::new(Lab))
    }
}

async fn drain(app: &TestApp) {
    for _ in 0..30 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// Xuất bằng `who`; trả đường dẫn tải.
async fn export(app: &TestApp, who: &str) -> String {
    let body = serde_json::json!({"exporter": "lab.items"});
    let answer = app.post("/api/v1/kernel/exports").token(who).json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    drain(app).await;
    let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
    format!("/api/v1/kernel/exports/{id}/download")
}

#[tokio::test]
async fn split_drops_the_exports_of_the_source() {
    TestDatabase::run(async |test| {
        let store = Arc::new(MemoryStorage::new());
        let builder = TestApp::builder(test)
            .module(Lab)
            .provide::<dyn Storage>(store.clone())
            .user_in("a", "exporter-a", 0xa1, &["lab.read"])
            .user_in("b", "exporter-b", 0xb1, &["lab.read"])
            .publish_users();
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let (ours, theirs) = (export(&app, "exporter-a").await, export(&app, "exporter-b").await);
        let status = async |who: &str, path: &str| {
            app.get(path).token(who).send().await.unwrap().status_code()
        };
        assert_eq!(status("exporter-a", &ours).await, StatusCode::OK);

        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        assert_eq!(status("exporter-a", &ours).await, StatusCode::NOT_FOUND);
        assert_eq!(status("exporter-b", &theirs).await, StatusCode::OK);
        assert_eq!(count(north.database(), "kernel_exports", north.id()).await, 0);

        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        all.sql("UPDATE kernel_jobs SET run_at = created_at WHERE completed_at IS NULL")
            .execute()
            .await
            .unwrap();
        all.commit().await.unwrap();
        drain(&app).await;
        let files = store.keys().await.unwrap();
        let files: Vec<_> = files.iter().filter(|key| key.contains("row-exports/")).collect();
        assert_eq!(files.len(), 1, "{files:?}");
        assert_eq!(status("exporter-b", &theirs).await, StatusCode::OK);
    })
    .await
    .unwrap();
}
