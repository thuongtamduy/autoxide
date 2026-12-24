//! Lỗi của lượt nhập theo ngôn ngữ người XEM (`Accept-Language`), không theo người nhập: lỗi từng cột, lỗi cả dòng của
//! module (có tham số), lý do cả lượt hỏng; JSON, CSV và MCP như nhau; dòng lưu trước khi có tham số vẫn đọc được. Chạy trên
//! cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::imports::{
    ColumnKind, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");
const COLUMNS: [ImportColumn; 2] = [
    ImportColumn::text("name", "Name.").required().max_length(15),
    ImportColumn::new("qty", ColumnKind::Integer, "How many."),
];
const LAB_ITEMS: Importer = Importer::new("lab.items", "Items, one per row.", LAB_WRITE, &COLUMNS);

struct Lab;

#[async_trait::async_trait]
impl ImportHandler for Lab {
    type Row = ();

    async fn check(&self, _: &ImportContext, row: &ImportRow) -> Result<(), Error> {
        let name = row.text("name").unwrap_or_default();
        if name.starts_with("trùng") {
            return Err(
                Error::conflict("lab.name_taken", "Item `{name}` exists.").with_param("name", name)
            );
        }
        Ok(())
    }

    async fn write(&self, _: &ImportContext, _: &TenantTx, _: Vec<()>) -> Result<(), Error> {
        Ok(())
    }
}

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "")
            .permissions([LAB_WRITE])
            .importers([LAB_ITEMS])
            .translation("vi", r#"{"lab.name_taken": "Đã có món `{name}`."}"#)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.import_handler(&LAB_ITEMS, Arc::new(Lab))
    }
}

const BASE: &str = "/api/v1/kernel/imports";

/// Nhập `csv` bằng phiên tiếng Anh của `ada`, chạy job tới hết; trả ID.
async fn import(app: &TestApp, csv: &str) -> String {
    let answer = app
        .request(Method::POST, &format!("{BASE}?importer=lab.items"))
        .token("ada")
        .header("accept-language", "en")
        .header("content-type", "text/csv")
        .bytes(csv.to_owned())
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            break;
        }
    }
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn read(app: &TestApp, path: &str, language: &str) -> autoxide_testkit::TestResponse {
    let answer = app
        .request(Method::GET, &format!("{BASE}{path}"))
        .token("ada")
        .header("accept-language", language)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer
}

fn messages(errors: &Value) -> Vec<String> {
    let list = errors["data"].as_array().unwrap();
    list.iter().map(|error| error["message"].as_str().unwrap().to_owned()).collect()
}

const ENGLISH: [&str; 3] =
    ["must be at most 15 characters", "must be a whole number", "Item `trùng {name}` exists."];
const VIETNAMESE: [&str; 3] =
    ["phải dài tối đa 15 ký tự", "phải là số nguyên", "Đã có món `trùng {name}`."];

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .module(Lab)
        .user("ada", 2, &["lab.write"])
        .publish_users()
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn loi_dong_theo_ngon_ngu_nguoi_xem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Tên chứa `{name}`: giá trị người dùng gõ không bị điền tiếp vào câu.
        let id = import(&app, "name,qty\nmột cái tên rất dài,x\ntrùng {name},1\n").await;
        let errors = format!("/{id}/errors");
        assert_eq!(messages(&read(&app, &errors, "en").await.json()), ENGLISH);
        let vietnamese = read(&app, &errors, "vi-VN,vi;q=0.9").await.json();
        assert_eq!(messages(&vietnamese), VIETNAMESE);
        // Mã và cột không đổi theo ngôn ngữ.
        assert_eq!(vietnamese["data"][2]["code"], "lab.name_taken");
        assert_eq!(vietnamese["data"][0]["column"], "name");

        let csv = format!("/{id}/errors/download");
        let text = read(&app, &csv, "vi").await.text();
        assert!(text.starts_with("row,column,code,message\r\n"), "{text}");
        for sentence in VIETNAMESE {
            assert!(text.contains(sentence), "missing `{sentence}` in {text}");
        }
        assert!(read(&app, &csv, "en").await.text().contains(ENGLISH[1]));

        let mcp = app.mcp("ada").await.unwrap();
        let answer =
            mcp.call_tool(tool("kernel.list_import_errors", json!({"id": id}))).await.unwrap();
        assert_eq!(messages(&answer.structured_content.unwrap()), ENGLISH);
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ly_do_ca_luot_hong_theo_ngon_ngu_nguoi_xem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let missing = import(&app, "qty\n1\n").await;
        let broken = import(&app, "name\n\"mở mà không đóng\n").await;
        for (id, code, english, vietnamese) in [
            (missing, "import_missing_columns", "has no column `name`", "không có cột `name`"),
            (
                broken,
                "import_unreadable_file",
                "cannot be read: a quoted cell in row 2 is never closed.",
                "Không đọc được file: ô mở ngoặc kép ở dòng 2 không bao giờ đóng.",
            ),
        ] {
            for (language, expected) in [("en", english), ("vi", vietnamese)] {
                let error =
                    read(&app, &format!("/{id}"), language).await.json()["data"]["error"].clone();
                assert_eq!(error["code"], code);
                assert!(error["message"].as_str().unwrap().contains(expected), "{error}");
            }
            let listed = read(&app, "", "vi").await.json();
            let row =
                listed["data"].as_array().unwrap().iter().find(|run| run["id"] == *id).unwrap();
            assert!(row["error"]["message"].as_str().unwrap().contains(vietnamese), "{row}");
        }
    })
    .await
    .unwrap();
}

/// Dòng lưu bởi bản trước (câu tiếng Anh đã điền, không tham số): trả nguyên câu, ở ngôn ngữ nào cũng vậy.
#[tokio::test]
async fn dong_loi_cua_ban_truoc_van_doc_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = import(&app, "name,qty\nbút,x\n").await;
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        all.sql("UPDATE kernel_import_errors SET message = 'is wrong {x}', params = NULL")
            .execute()
            .await
            .unwrap();
        all.commit().await.unwrap();
        for language in ["en", "vi"] {
            let errors = read(&app, &format!("/{id}/errors"), language).await.json();
            assert_eq!(messages(&errors), ["is wrong {x}"], "{language}");
        }
    })
    .await
    .unwrap();
}
