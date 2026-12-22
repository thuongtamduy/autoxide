//! Nhập dữ liệu hàng loạt: importer khai trong manifest (khai sai thì không khởi động), danh sách importer theo
//! permission, file mẫu, dry run báo lỗi đúng dòng, nhập thật ghi theo lô, lỗi máy chủ giữa chừng thì lượt chạy lại đi
//! tiếp từ lô cuối đã commit (không ghi trùng), huỷ, cách ly khách, `.xlsx`, CSV lỗi chống chèn công thức, MCP cùng
//! service. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::imports::{
    ColumnKind, ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");

const COLUMNS: [ImportColumn; 2] = [
    ImportColumn::text("name", "Name of the item.").required().max_length(100),
    ImportColumn::new("qty", ColumnKind::Integer, "How many."),
];

const LAB_ITEMS: Importer = Importer::new("lab.items", "Items, one per row.", LAB_WRITE, &COLUMNS);

#[derive(Record, Clone, Debug, PartialEq, Eq)]
// Bảng tên `kernel_…` vì crate đang biên dịch là `autoxide-kernel` (derive kiểm tiền tố); test tự tạo bảng.
#[record(table = "kernel_t_lab_items", scope = tenant)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    qty: Option<i64>,
}

/// Ghi nhận của module thử: lượt ghi nào hỏng một lần (lỗi máy chủ), các lô `before_write` / `after_write`.
#[derive(Default)]
struct Trace {
    fail_once_on: Option<String>,
    batches: Vec<(String, bool)>,
}

struct LabImport(Arc<Mutex<Trace>>);

#[async_trait::async_trait]
impl ImportHandler for LabImport {
    type Row = Item;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Item, Error> {
        let name = row.text("name").unwrap_or_default().to_owned();
        if name == "cancel-here" {
            // Như một lệnh huỷ commit đúng lúc lô đang được kiểm (giữa đọc lô và ghi lô).
            let transaction = context.tenant().db().begin_write().await?;
            transaction
                .sql("UPDATE kernel_imports SET status = 'cancelled' WHERE tenant_id = :tenant")
                .execute()
                .await?;
            transaction.commit().await?;
        }
        if name == "boom" {
            return Err(Error::validation(vec![FieldError::new(
                "name",
                "reserved",
                "`boom` is reserved",
            )]));
        }
        Ok(Item {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(context.tenant().id()),
            name,
            qty: row.integer("qty"),
        })
    }

    async fn before_write(
        &self,
        _: &ImportContext,
        batch: &ImportBatch,
        rows: &[Item],
    ) -> Result<(), Error> {
        assert_eq!(batch.len(), rows.len());
        Ok(())
    }

    async fn write(
        &self,
        _: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<Item>,
    ) -> Result<(), Error> {
        let fail = {
            let mut trace = self.0.lock().unwrap();
            let hit = trace
                .fail_once_on
                .as_ref()
                .is_some_and(|name| rows.iter().any(|row| &row.name == name));
            if hit {
                trace.fail_once_on = None;
            }
            hit
        };
        if fail {
            return Err(Error::internal("the disk is full"));
        }
        for row in rows {
            let name = row.name.clone();
            transaction.insert(row).exec().await.map_err(|error| {
                if autoxide_kernel::db::is_unique_violation(&error) {
                    Error::conflict("lab.name_taken", "Item `{name}` exists.")
                        .with_param("name", name)
                } else {
                    error
                }
            })?;
        }
        Ok(())
    }

    async fn after_write(
        &self,
        _: &ImportContext,
        batch: &ImportBatch,
        committed: bool,
    ) -> Result<(), Error> {
        self.0.lock().unwrap().batches.push((batch.reference().to_owned(), committed));
        Ok(())
    }
}

struct Lab {
    trace: Arc<Mutex<Trace>>,
    importers: Vec<Importer>,
}

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "").permissions([LAB_WRITE]).importers(self.importers.clone())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.import_handler(&LAB_ITEMS, Arc::new(LabImport(self.trace.clone())))
    }
}

async fn app(test: &TestDatabase) -> (TestApp, Arc<Mutex<Trace>>) {
    let trace = Arc::new(Mutex::new(Trace::default()));
    let app = TestApp::builder(test)
        .module(Lab { trace: trace.clone(), importers: vec![LAB_ITEMS] })
        .tenant("acme")
        .tenant("beta")
        .user_in("acme", "ada", 2, &["lab.write"])
        .user_in("acme", "bob", 3, &["lab.write"])
        .user_in("acme", "boss", 4, &["kernel.imports.manage"])
        .user_in("acme", "guest", 5, &[])
        .user_in("beta", "eve", 6, &["lab.write", "kernel.imports.manage"])
        // Job kiểm lại người nhập trước mỗi lô qua bộ xác thực (`PrincipalSnapshot::recheck`).
        .publish_users()
        .build()
        .await
        .unwrap();
    autoxide_testkit::register_tenant_tables(&["kernel_t_lab_items"]);
    let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    for statement in [
        "CREATE TABLE kernel_t_lab_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name varchar(100) NOT NULL, \
         qty bigint)",
        "CREATE UNIQUE INDEX kernel_t_lab_items_name ON kernel_t_lab_items (tenant_id, name)",
    ] {
        all.sql(statement).execute().await.unwrap();
    }
    all.commit().await.unwrap();
    (app, trace)
}

const BASE: &str = "/api/v1/kernel/imports";

/// Chạy job tới khi hết việc tới hạn (worker test chạy một job mỗi lượt; lịch của kernel cũng chiếm lượt).
async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// Tạo lượt nhập `body` bằng importer `lab.items`; `query` thêm sau `importer=…`.
async fn create(
    app: &TestApp,
    token: &str,
    query: &str,
    body: impl Into<Vec<u8>>,
) -> (StatusCode, Value) {
    let answer = app
        .request(Method::POST, &format!("{BASE}?importer=lab.items{query}"))
        .token(token)
        .header("content-type", "text/csv")
        .bytes(body)
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

async fn get(app: &TestApp, token: &str, path: &str) -> (StatusCode, Value) {
    let answer =
        app.request(Method::GET, &format!("{BASE}{path}")).token(token).send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn items(app: &TestApp, slug: &str) -> Vec<Item> {
    let tenant = app.tenant(slug).await.unwrap();
    tenant.db().read_latest().find::<Item>().order_asc(Item::NAME).all().await.unwrap()
}

#[tokio::test]
async fn khai_importer_sai_thi_khong_khoi_dong() {
    TestDatabase::run(async |test| {
        const WRONG: Importer =
            Importer::new("other.items", "", Permission::new("other.write", "x"), &[]);
        let error = TestApp::builder(test)
            .module(Lab { trace: Arc::default(), importers: vec![WRONG] })
            .build()
            .await
            .err()
            .expect("a wrong importer must stop the start");
        let text = error.to_string();
        assert!(text.contains("other.items"), "{text}");
        assert!(text.contains("no description"), "{text}");
        assert!(text.contains("declares no column"), "{text}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_importer_theo_permission_va_file_mau() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (status, listed) = get(&app, "ada", "/importers").await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["data"][0]["key"], "lab.items");
        assert_eq!(listed["data"][0]["permission"], "lab.write");
        assert_eq!(listed["data"][0]["columns"][1], json!({"name": "qty", "type": "integer", "required": false, "max_length": null, "description": "How many."}));
        let (_, none) = get(&app, "guest", "/importers").await;
        assert_eq!(none["data"], json!([]));

        let answer =
            app.request(Method::GET, &format!("{BASE}/importers/lab.items/template")).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(answer.text(), "name,qty\r\n");
        let (status, refused) = get(&app, "guest", "/importers/lab.items/template").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let (status, missing) = get(&app, "ada", "/importers/lab.nothing/template").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(missing["code"], "import_importer_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dry_run_bao_loi_dung_dong_va_khong_ghi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // BOM, dấu `;`, ô có ngoặc kép xuống dòng, dòng trống, cột thừa, tiêu đề khác hoa thường.
        let csv = "\u{feff}Name;Qty;Note\r\nBút;12;x\r\n\"Thước\nkẻ\";abc;\r\n\r\n;5;\r\nboom;1;\r\n=HYPERLINK();2;\r\n";
        let (status, created) = create(&app, "ada", "&dry_run=true&name=items.csv", csv).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["status"], "queued");
        assert_eq!(created["data"]["format"], "csv");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;

        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        let import = &import["data"];
        assert_eq!(import["status"], "succeeded", "{import}");
        assert_eq!(import["total_rows"], 5);
        assert_eq!(import["rows_read"], 5);
        assert_eq!(import["rows_valid"], 2);
        assert_eq!(import["rows_failed"], 3);
        assert_eq!(import["rows_written"], 0);
        assert_eq!(import["file_name"], "items.csv");
        assert!(items(&app, "acme").await.is_empty(), "a dry run writes nothing");

        let (_, errors) = get(&app, "ada", &format!("/{id}/errors")).await;
        let rows: Vec<(i64, &str, &str)> = errors["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| (error["row"].as_i64().unwrap(), error["column"].as_str().unwrap(), error["code"].as_str().unwrap()))
            .collect();
        // Dòng 3 là bản ghi thứ ba (ô xuống dòng vẫn là một bản ghi), dòng trống bị bỏ qua nhưng vẫn đếm số dòng.
        assert_eq!(rows, vec![(3, "qty", "integer"), (5, "name", "required"), (6, "name", "reserved")]);

        let answer =
            app.request(Method::GET, &format!("{BASE}/{id}/errors/download")).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert!(answer.header("content-type").starts_with("text/csv"));
        let text = answer.text();
        assert!(text.starts_with("row,column,code,message\r\n3,qty,integer,must be a whole number\r\n"), "{text}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_that_ghi_theo_lo_va_chay_lai_sau_loi_may_chu_khong_ghi_trung() {
    TestDatabase::run(async |test| {
        let (app, trace) = app(test).await;
        // 480 dòng = 3 lô (200, 200, 80); dòng `item-0270` (lô thứ hai) làm lần ghi đầu hỏng như đĩa đầy.
        let mut csv = String::from("name,qty\n");
        for n in 0..480 {
            csv.push_str(&format!("item-{n:04},{n}\n"));
        }
        trace.lock().unwrap().fail_once_on = Some("item-0270".to_owned());
        let (status, created) = create(&app, "ada", "", csv).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;

        // Lô đầu đã commit, lô hai hỏng: lượt vẫn chạy, tiến độ dừng ở 200.
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["status"], "running", "{import}");
        assert_eq!(import["data"]["rows_written"], 200);
        assert_eq!(items(&app, "acme").await.len(), 200);

        // Job tới hạn chạy lại: đi tiếp từ dòng 201, không ghi lại lô đầu.
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        all.sql("UPDATE kernel_jobs SET run_at = created_at WHERE completed_at IS NULL")
            .execute()
            .await
            .unwrap();
        all.commit().await.unwrap();
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        let import = &import["data"];
        assert_eq!(import["status"], "succeeded", "{import}");
        assert_eq!(
            (
                import["rows_read"].clone(),
                import["rows_written"].clone(),
                import["rows_failed"].clone()
            ),
            (json!(480), json!(480), json!(0))
        );
        let written = items(&app, "acme").await;
        assert_eq!(written.len(), 480);
        assert_eq!(written[479].qty, Some(479));
        // Lô hỏng được giữ chỗ lại với cùng tên lô (lượt chạy lại không giữ thêm).
        let batches = trace.lock().unwrap().batches.clone();
        let second = format!("kernel.import:{id}:202:200");
        assert_eq!(
            batches.iter().filter(|(reference, _)| *reference == second).count(),
            2,
            "{batches:?}"
        );
        assert!(batches.contains(&(second.clone(), false)) && batches.contains(&(second, true)));

        // Chạy lại job lần nữa không làm gì; file tạm đã xoá.
        drain(&app).await;
        assert_eq!(items(&app, "acme").await.len(), 480);
        let tenant = app.tenant("acme").await.unwrap();
        let chunks = tenant
            .db()
            .read_latest()
            .sql("SELECT import_id FROM kernel_import_chunks WHERE tenant_id = :tenant")
            .all::<(Uuid,)>()
            .await
            .unwrap();
        assert!(chunks.is_empty(), "the file is deleted when the import ends");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_bi_tu_choi_luc_ghi_thi_ghi_tung_dong() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (status, _) = create(&app, "ada", "", "name\nbút\n").await;
        assert_eq!(status, StatusCode::CREATED);
        drain(&app).await;
        // `bút` đã có: lô bị từ chối, kernel ghi từng dòng, chỉ dòng trùng báo lỗi.
        let (_, created) = create(&app, "ada", "", "name\nthước\nbút\ntẩy\n").await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["rows_written"], 2, "{import}");
        assert_eq!(import["data"]["rows_failed"], 1);
        let (_, errors) = get(&app, "ada", &format!("/{id}/errors")).await;
        assert_eq!(errors["data"][0]["row"], 3);
        assert_eq!(errors["data"][0]["code"], "lab.name_taken");
        assert_eq!(errors["data"][0]["column"], Value::Null);
        let names: Vec<String> =
            items(&app, "acme").await.into_iter().map(|item| item.name).collect();
        assert_eq!(names, ["bút", "thước", "tẩy"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn huy_cach_ly_khach_va_quyen_xem() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (status, refused) = create(&app, "guest", "", "name\nx\n").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let (status, unknown) =
            create(&app, "ada", "&mapping=%7B%22T%22%3A%22nope%22%7D", "T\nx\n").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{unknown}");
        assert_eq!(unknown["errors"][0]["code"], "unknown_column");
        let (status, empty) = create(&app, "ada", "", "").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{empty}");

        let (_, created) = create(&app, "ada", "", "name\nx\n").await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        // Người khác cùng khách không có quyền quản trị: không thấy, không huỷ được; quản trị nhập thấy.
        assert_eq!(get(&app, "bob", &format!("/{id}")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(get(&app, "bob", "").await.1["data"], json!([]));
        assert_eq!(get(&app, "boss", "").await.1["data"][0]["id"], id.as_str());
        // Khách khác không thấy, kể cả quản trị nhập của khách đó.
        let (status, hidden) = get(&app, "eve", &format!("/{id}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(hidden["code"], "import_not_found");
        assert_eq!(get(&app, "eve", "").await.1["data"], json!([]));
        let answer = app
            .request(Method::POST, &format!("{BASE}/{id}/cancel"))
            .token("eve")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        let answer = app
            .request(Method::POST, &format!("{BASE}/{id}/cancel"))
            .token("bob")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);

        let answer = app
            .request(Method::POST, &format!("{BASE}/{id}/cancel"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"]["status"], "cancelled");
        drain(&app).await;
        assert!(items(&app, "acme").await.is_empty(), "a cancelled import writes nothing");
        let answer = app
            .request(Method::POST, &format!("{BASE}/{id}/cancel"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CONFLICT);
        assert_eq!(answer.json()["code"], "import_not_cancellable");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_xlsx_va_thieu_cot_bat_buoc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let xlsx = include_bytes!("../../fixtures/imports/items.xlsx").to_vec();
        let (status, created) = create(&app, "ada", "", xlsx).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["format"], "xlsx");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["status"], "succeeded", "{import}");
        assert_eq!(import["data"]["rows_written"], 2);
        let (_, errors) = get(&app, "ada", &format!("/{id}/errors")).await;
        // Hàng 3 của sheet trống (bỏ qua); số dòng lỗi là số hàng trong sheet.
        assert_eq!(errors["data"][0]["row"], 5);
        assert_eq!(errors["data"][0]["code"], "integer");
        let written: Vec<(String, Option<i64>)> =
            items(&app, "acme").await.into_iter().map(|item| (item.name, item.qty)).collect();
        assert_eq!(written, [("Bút bi".to_owned(), Some(12)), ("Thước kẻ".to_owned(), Some(3))]);

        // Thiếu cột bắt buộc: cả lượt hỏng trước khi ghi dòng nào.
        let (_, created) = create(&app, "ada", "", "qty\n1\n").await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["status"], "failed");
        assert_eq!(import["data"]["error"]["code"], "import_missing_columns");
        // Ánh xạ cột: tiêu đề khác tên được nối vào cột của importer.
        let mapping = "&mapping=%7B%22T%C3%AAn%22%3A%22name%22%7D";
        let (_, created) = create(&app, "ada", mapping, "Tên\nkéo\n").await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["rows_written"], 1, "{import}");
        assert_eq!(import["data"]["mapping"], json!({"Tên": "name"}));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mcp_tao_va_xem_luot_nhap_cung_service() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mcp = app.mcp("ada").await.unwrap();
        let listed = mcp.call_tool(tool("kernel.list_importers", json!({}))).await.unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"][0]["key"], "lab.items");
        let created = mcp
            .call_tool(tool(
                "kernel.create_import",
                json!({"importer": "lab.items", "content": "name,qty\nghim,4\n", "dry_run": false}),
            ))
            .await
            .unwrap();
        let created = created.structured_content.unwrap();
        let id = created["id"]
            .as_str()
            .unwrap_or_else(|| created["data"]["id"].as_str().unwrap())
            .to_owned();
        drain(&app).await;
        let got = mcp.call_tool(tool("kernel.get_import", json!({"id": id}))).await.unwrap();
        let got = got.structured_content.unwrap();
        let view = if got.get("data").is_some() { got["data"].clone() } else { got };
        assert_eq!(view["status"], "succeeded", "{view}");
        assert_eq!(view["rows_written"], 1);
        let errors =
            mcp.call_tool(tool("kernel.list_import_errors", json!({"id": id}))).await.unwrap();
        assert!(errors.structured_content.unwrap()["pagination"].is_object());
        // Huỷ qua MCP một lượt chưa chạy: không ghi gì.
        let queued = mcp
            .call_tool(tool(
                "kernel.create_import",
                json!({"importer": "lab.items", "content": "name\nkhong-ghi\n"}),
            ))
            .await
            .unwrap();
        let queued = queued.structured_content.unwrap()["data"]["id"].as_str().unwrap().to_owned();
        let cancelled =
            mcp.call_tool(tool("kernel.cancel_import", json!({"id": queued}))).await.unwrap();
        assert_eq!(cancelled.structured_content.unwrap()["data"]["status"], "cancelled");
        drain(&app).await;
        mcp.cancel().await.unwrap();

        let guest = app.mcp("guest").await.unwrap();
        let refused = guest
            .call_tool(tool(
                "kernel.create_import",
                json!({"importer": "lab.items", "content": "name\nx\n"}),
            ))
            .await
            .unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "permission_denied");
        guest.cancel().await.unwrap();
        assert_eq!(items(&app, "acme").await.len(), 1);
    })
    .await
    .unwrap();
}

/// Mọi job đang chờ tới hạn ngay (job lỗi chờ backoff, job tự hoãn).
async fn time_passes(app: &TestApp) {
    let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    all.sql("UPDATE kernel_jobs SET run_at = created_at WHERE completed_at IS NULL")
        .execute()
        .await
        .unwrap();
    all.commit().await.unwrap();
}

#[tokio::test]
async fn huy_khi_dang_chay_thi_dung_truoc_lo_ke_tiep() {
    TestDatabase::run(async |test| {
        let (app, trace) = app(test).await;
        let mut csv = String::from("name\n");
        for n in 0..480 {
            csv.push_str(&format!("item-{n:04}\n"));
        }
        trace.lock().unwrap().fail_once_on = Some("item-0270".to_owned());
        let (_, created) = create(&app, "ada", "", csv).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;
        assert_eq!(get(&app, "ada", &format!("/{id}")).await.1["data"]["status"], "running");
        let answer = app
            .request(Method::POST, &format!("{BASE}/{id}/cancel"))
            .token("boss")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        // Job chạy lại sau lệnh huỷ: không ghi lô nào nữa, lượt vẫn `cancelled`.
        time_passes(&app).await;
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["status"], "cancelled", "{import}");
        assert_eq!(import["data"]["rows_written"], 200);
        assert_eq!(items(&app, "acme").await.len(), 200);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xlsx_giai_nen_qua_lon_bi_tu_choi() {
    TestDatabase::run(async |test| {
        use std::io::Write as _;
        let (app, _) = app(test).await;
        // 60 MiB chữ `A` nén còn vài chục KiB: quá 2 lần `AUTOXIDE_IMPORT_MAX_BYTES` (20 MiB) cho bảng chuỗi dùng chung.
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("xl/sharedStrings.xml", options).unwrap();
        let block = vec![b'A'; 1024 * 1024];
        for _ in 0..60 {
            zip.write_all(&block).unwrap();
        }
        let bomb = zip.finish().unwrap().into_inner();
        assert!(bomb.len() < 1024 * 1024, "{}", bomb.len());
        let (status, created) = create(&app, "ada", "", bomb).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["format"], "xlsx");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["status"], "failed", "{import}");
        assert_eq!(import["data"]["error"]["code"], "import_unreadable_file");
        assert!(
            import["data"]["error"]["message"].as_str().unwrap().contains("unpacks to more"),
            "{import}"
        );
    })
    .await
    .unwrap();
}

/// Gói đổi được giữa chừng: `missing` → gói chưa có module `lab`; `locked` → thuê bao chỉ đọc.
#[derive(Default)]
struct Plan {
    missing: std::sync::atomic::AtomicBool,
    locked: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl autoxide_kernel::unstable::entitlement::Entitlements for Plan {
    async fn snapshot(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
    ) -> Result<Arc<autoxide_kernel::unstable::entitlement::TenantEntitlements>, Error> {
        use std::sync::atomic::Ordering;
        let mut plan = autoxide_kernel::unstable::entitlement::TenantEntitlements::default();
        if !self.missing.load(Ordering::SeqCst) {
            plan = plan.enable_module("lab");
        }
        if self.locked.load(Ordering::SeqCst) {
            plan.access = autoxide_kernel::unstable::entitlement::TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
    }

    async fn reserve(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn release(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn goi_khong_co_module_hay_chi_doc_thi_khong_nhap() {
    TestDatabase::run(async |test| {
        use std::sync::atomic::Ordering;
        let plan = Arc::new(Plan::default());
        let entitlements: Arc<dyn autoxide_kernel::unstable::entitlement::Entitlements> = plan.clone();
        let app = TestApp::builder(test)
            .module(Lab { trace: Arc::default(), importers: vec![LAB_ITEMS] })
            .tenant("acme")
            .user_in("acme", "ada", 2, &["lab.write"])
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(entitlements)
            .publish_users()
            .build()
            .await
            .unwrap();
        autoxide_testkit::register_tenant_tables(&["kernel_t_lab_items"]);
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        all.sql("CREATE TABLE kernel_t_lab_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name varchar(100) NOT NULL, qty bigint)").execute().await.unwrap();
        all.commit().await.unwrap();

        // Gói không có module `lab`: như `POST /api/v1/lab/…`, nhập vào `lab` bị từ chối, importer không hiện.
        plan.missing.store(true, Ordering::SeqCst);
        assert_eq!(get(&app, "ada", "/importers").await.1["data"], json!([]));
        let (status, refused) = create(&app, "ada", "", "name\nx\n").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "module_not_enabled");
        plan.missing.store(false, Ordering::SeqCst);
        plan.locked.store(true, Ordering::SeqCst);
        let (status, refused) = create(&app, "ada", "", "name\nx\n").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "tenant_read_only");

        // Gói đổi sau khi lượt đã xếp: job hoãn, không ghi; gói mở lại thì lượt chạy tiếp.
        plan.locked.store(false, Ordering::SeqCst);
        let (_, created) = create(&app, "ada", "", "name\nx\n").await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        plan.locked.store(true, Ordering::SeqCst);
        drain(&app).await;
        assert_eq!(get(&app, "ada", &format!("/{id}")).await.1["data"]["status"], "running");
        assert!(items(&app, "acme").await.is_empty());
        plan.locked.store(false, Ordering::SeqCst);
        time_passes(&app).await;
        drain(&app).await;
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["status"], "succeeded", "{import}");
        assert_eq!(items(&app, "acme").await.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn huy_xen_giua_lo_thi_lo_do_khong_ghi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (_, created) = create(&app, "ada", "", "name\nmot\ncancel-here\nba\n").await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;
        // Câu cập nhật tiến độ chỉ khớp lượt còn `running`: lô bị huỷ giữa chừng không ghi dòng nào.
        let (_, import) = get(&app, "ada", &format!("/{id}")).await;
        assert_eq!(import["data"]["status"], "cancelled", "{import}");
        assert_eq!(import["data"]["rows_written"], 0);
        assert!(items(&app, "acme").await.is_empty());
    })
    .await
    .unwrap();
}

/// File nhập nằm thẳng trong thân request: route đó nhận tới `AUTOXIDE_IMPORT_MAX_BYTES` dù mức chung nhỏ hơn, và dừng ở
/// đúng con số đó.
#[tokio::test]
async fn than_file_nhap_co_tran_rieng() {
    TestDatabase::run(async |test| {
        let trace = Arc::new(Mutex::new(Trace::default()));
        let app = TestApp::builder(test)
            .module(Lab { trace, importers: vec![LAB_ITEMS] })
            .setting("AUTOXIDE_HTTP_BODY_LIMIT_BYTES", "1024")
            .setting("AUTOXIDE_IMPORT_MAX_BYTES", "4096")
            .user("ada", 2, &["lab.write"])
            .publish_users()
            .build()
            .await
            .unwrap();
        let send = async |bytes: usize| {
            let mut body = b"name,qty\n".to_vec();
            while body.len() + 4 <= bytes {
                body.extend(b"a,1\n");
            }
            body.resize(bytes, b'\n');
            app.request(Method::POST, &format!("{BASE}?importer=lab.items"))
                .token("ada")
                .header("content-type", "text/csv")
                .header("content-length", &bytes.to_string())
                .bytes(body)
                .send()
                .await
                .unwrap()
        };
        let answer = send(4096).await;
        assert!(answer.status_code().as_u16() < 300, "{}", answer.text());
        let answer = send(4097).await;
        assert_eq!(answer.status_code(), StatusCode::PAYLOAD_TOO_LARGE, "{}", answer.text());
        assert_eq!(answer.json()["code"], "payload_too_large");
    })
    .await
    .unwrap();
}
