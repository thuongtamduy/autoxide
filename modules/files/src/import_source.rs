//! Nguồn file cho nhập hàng loạt của kernel: `POST /api/v1/kernel/imports?file_id=…` đọc file người dùng đã tải lên
//! qua `dyn UploadedFiles`. Đọc bằng đúng `Files::open` — luật xem của `files` (chủ file còn `files.upload`, hay
//! `files.manage`; file chưa quét xong / nhiễm thì từ chối) — nên nhập không đọc được file mà người nhập không tải xuống
//! được. Kernel không phụ thuộc module này: không cài `files` thì nhập chỉ nhận file trong thân request.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::imports::{UploadedFile, UploadedFiles};
use uuid::Uuid;

use crate::service::FileService;

/// `dyn UploadedFiles` của module `files`.
pub(crate) struct ImportSource(pub(crate) Arc<FileService>);

#[autoxide_kernel::async_trait]
impl UploadedFiles for ImportSource {
    async fn open_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<UploadedFile, Error> {
        let opened = crate::api::Files::open(self.0.as_ref(), tenant, principal, id).await?;
        Ok(UploadedFile::new(opened.info.name, opened.info.size, opened.content))
    }
}

#[cfg(test)]
mod tests {
    //! Nhập theo `file_id` (cả hai database): file của chính mình nhập được; file của người khác báo như không có
    //! (`files.file_not_found`), không đọc gì; không có permission của importer thì từ chối trước khi mở file.

    use std::sync::{Arc, Mutex};

    use autoxide_kernel::access::Permission;
    use autoxide_kernel::db::TenantTx;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use autoxide_kernel::unstable::imports::{
        ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
    };
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::{Value, json};
    use uuid::Uuid;

    use crate::testing::upload_http;

    const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");
    const COLUMNS: [ImportColumn; 1] = [ImportColumn::text("name", "Name.").required()];
    const LAB_ITEMS: Importer = Importer::new("lab.items", "Items.", LAB_WRITE, &COLUMNS);

    /// Importer thử: ghi tên vào bộ nhớ (đủ để biết file đã được đọc đúng).
    struct Lab(Arc<Mutex<Vec<String>>>);

    #[autoxide_kernel::async_trait]
    impl ImportHandler for Lab {
        type Row = String;

        async fn check(&self, _: &ImportContext, row: &ImportRow) -> Result<String, Error> {
            Ok(row.text("name").unwrap_or_default().to_owned())
        }

        async fn write(
            &self,
            _: &ImportContext,
            _: &TenantTx,
            rows: Vec<String>,
        ) -> Result<(), Error> {
            self.0.lock().unwrap().extend(rows);
            Ok(())
        }
    }

    struct LabModule(Arc<Mutex<Vec<String>>>);

    impl Module for LabModule {
        fn manifest(&self) -> Manifest {
            Manifest::new("lab", "").permissions([LAB_WRITE]).importers([LAB_ITEMS])
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.import_handler(&LAB_ITEMS, Arc::new(Lab(self.0.clone())))
        }
    }

    async fn drain(app: &TestApp) {
        for _ in 0..20 {
            if app.run_jobs().await.unwrap() == 0 {
                return;
            }
        }
        panic!("the job queue did not empty");
    }

    async fn import(app: &TestApp, who: &str, file: &str) -> (StatusCode, Value) {
        let answer = app
            .post(&format!("/api/v1/kernel/imports?importer=lab.items&file_id={file}"))
            .token(who)
            .send()
            .await
            .unwrap();
        (answer.status_code(), answer.json())
    }

    #[tokio::test]
    async fn nhap_tu_file_da_tai_len() {
        TestDatabase::run(async |test| {
            let written = Arc::new(Mutex::new(Vec::new()));
            let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
            let app = TestApp::builder(test)
                .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
                .user("ada", 0xada, &["files.upload", "lab.write"])
                .user("bob", 0xb0b, &["files.upload", "lab.write"])
                .user("guest", 0x9e57, &["files.upload"])
                .module(crate::module())
                .module(LabModule(written.clone()))
                // Lượt nhập kiểm lại người nhập trước mỗi lô qua bộ xác thực của module.
                .publish_users()
                .build()
                .await
                .unwrap();
            let (status, body) =
                upload_http(&app, "ada", "items.csv", "text/csv", b"name\nbut\nthuoc\n").await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let file = body["data"]["file"]["id"].as_str().unwrap().to_owned();

            // Người khác (có permission của importer) không đọc được file của ada: như không có.
            let (status, refused) = import(&app, "bob", &file).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
            assert_eq!(refused["code"], "files.file_not_found");
            // Không có permission của importer: từ chối trước khi mở file.
            let (status, refused) = import(&app, "guest", &file).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");

            let (status, created) = import(&app, "ada", &file).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["data"]["file_name"], "items.csv");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            drain(&app).await;
            let answer =
                app.get(&format!("/api/v1/kernel/imports/{id}")).token("ada").send().await.unwrap();
            assert_eq!(answer.json()["data"]["status"], "succeeded", "{}", answer.text());
            assert_eq!(*written.lock().unwrap(), ["but", "thuoc"]);

            // MCP: cùng đường.
            let mcp = app.mcp("ada").await.unwrap();
            let call = mcp
                .call_tool(autoxide_testkit::tool(
                    "kernel.create_import",
                    json!({"importer": "lab.items", "file_id": file, "dry_run": true}),
                ))
                .await
                .unwrap();
            let call = call.structured_content.unwrap();
            assert_eq!(call["data"]["dry_run"], true, "{call}");
            mcp.cancel().await.unwrap();
        })
        .await
        .unwrap();
    }
}
