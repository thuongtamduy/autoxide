//! Nhóm dòng của khung nhập (`Importer::grouped_by`), ví dụ một chứng từ nhiều dòng: cùng ghi trong một transaction hoặc cùng không; một dòng
//! sai, cả nhóm bị từ chối; nhóm dài hơn phần còn lại của lô vẫn nằm trọn một lô, kể cả khi chạy lại sau lỗi máy chủ; file để nhóm rời nhau thì
//! dừng trước khi ghi. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::imports::{
    ColumnKind, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const WRITE: Permission = Permission::new("books.write", "Add documents.");
const COLUMNS: [ImportColumn; 2] = [
    ImportColumn::text("document", "Number of the document.").required(),
    ImportColumn::new("amount", ColumnKind::Integer, "Amount of the line.").required(),
];
const DOCUMENTS: Importer =
    Importer::new("books.documents", "Documents, one row per line.", WRITE, &COLUMNS)
        .grouped_by("document");

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_t_book_lines", scope = tenant)]
struct Line {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    document: String,
    amount: i64,
}

/// Các lần ghi: mỗi lần là số dòng theo chứng từ. `disk_full_on`: lần ghi đầu có chứng từ này hỏng như lỗi máy chủ.
#[derive(Default)]
struct Trace {
    writes: Vec<BTreeMap<String, usize>>,
    disk_full_on: Option<String>,
}

struct Documents(Arc<Mutex<Trace>>);

#[async_trait::async_trait]
impl ImportHandler for Documents {
    type Row = Line;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Line, Error> {
        let amount = row.integer("amount").unwrap_or_default();
        if amount == 13 {
            let problem = FieldError::new("amount", "unlucky", "must not be 13");
            return Err(Error::validation(vec![problem]));
        }
        Ok(Line {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(context.tenant().id()),
            document: row.text("document").unwrap_or_default().to_owned(),
            amount,
        })
    }

    // Chứng từ tên `even…` phải cân: tổng các dòng bằng 0.
    async fn check_group(&self, _: &ImportContext, rows: &[Line]) -> Result<(), Error> {
        assert!(rows.iter().all(|row| row.document == rows[0].document), "{rows:?}");
        let total: i64 = rows.iter().map(|row| row.amount).sum();
        if rows[0].document.starts_with("even") && total != 0 {
            return Err(Error::conflict("books.unbalanced", "The lines do not add up to zero."));
        }
        Ok(())
    }

    async fn write(
        &self,
        _: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<Line>,
    ) -> Result<(), Error> {
        let mut documents: BTreeMap<String, usize> = BTreeMap::new();
        for row in &rows {
            *documents.entry(row.document.clone()).or_default() += 1;
        }
        // Lỗi ở dòng cuối cùng của chứng từ, sau khi các dòng trước đã ghi: transaction phải bỏ hết.
        for row in rows {
            let taken = row.document == "taken" && row.amount == 3;
            transaction.insert(row).exec().await?;
            if taken {
                return Err(Error::conflict("books.number_taken", "The number is taken."));
            }
        }
        let mut trace = self.0.lock().unwrap();
        if trace.disk_full_on.as_ref().is_some_and(|name| documents.contains_key(name)) {
            trace.disk_full_on = None;
            return Err(Error::internal("the disk is full"));
        }
        trace.writes.push(documents);
        Ok(())
    }
}

struct Books {
    trace: Arc<Mutex<Trace>>,
    importer: Importer,
}

impl Module for Books {
    fn manifest(&self) -> Manifest {
        Manifest::new("books", "").permissions([WRITE]).importers([self.importer])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.import_handler(&DOCUMENTS, Arc::new(Documents(self.trace.clone())))
    }
}

struct Bench {
    app: TestApp,
    trace: Arc<Mutex<Trace>>,
}

async fn bench(test: &TestDatabase) -> Bench {
    let trace = Arc::new(Mutex::new(Trace::default()));
    let app = TestApp::builder(test)
        .module(Books { trace: trace.clone(), importer: DOCUMENTS })
        .tenant("acme")
        .user_in("acme", "ada", 2, &["books.write"])
        .publish_users()
        .build()
        .await
        .unwrap();
    autoxide_testkit::register_tenant_tables(&["kernel_t_book_lines"]);
    let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let table = "CREATE TABLE kernel_t_book_lines (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
                 document varchar(100) NOT NULL, amount bigint NOT NULL)";
    all.sql(table).execute().await.unwrap();
    all.commit().await.unwrap();
    Bench { app, trace }
}

impl Bench {
    /// Nhập `csv` tới khi hết job; trả lượt nhập và các lỗi `(dòng, cột, code)`.
    async fn import(&self, query: &str, csv: String) -> (Value, Vec<(i64, Value, String)>) {
        const BASE: &str = "/api/v1/kernel/imports";
        let post = self.app.post(&format!("{BASE}?importer=books.documents{query}")).token("ada");
        let answer = post.header("content-type", "text/csv").bytes(csv).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        for _ in 0..40 {
            if self.app.run_jobs().await.unwrap() == 0 {
                // Lần thử lại sau lỗi máy chủ chờ một lúc.
                self.app.clock().advance(autoxide_kernel::time::Duration::from_mins(5));
                if self.app.run_jobs().await.unwrap() == 0 {
                    break;
                }
            }
        }
        let get =
            async |path: String| self.app.get(&path).token("ada").send().await.unwrap().json();
        let import = get(format!("{BASE}/{id}")).await["data"].clone();
        let errors = get(format!("{BASE}/{id}/errors")).await;
        let errors = errors["data"].as_array().unwrap().iter().map(|error| {
            let code = error["code"].as_str().unwrap().to_owned();
            (error["row"].as_i64().unwrap(), error["column"].clone(), code)
        });
        (import, errors.collect())
    }

    /// Số dòng đã lưu theo chứng từ.
    async fn saved(&self) -> BTreeMap<String, usize> {
        let tenant = self.app.tenant("acme").await.unwrap();
        let mut saved = BTreeMap::new();
        for line in tenant.db().read_latest().find::<Line>().all().await.unwrap() {
            *saved.entry(line.document).or_default() += 1;
        }
        saved
    }
}

fn csv(lines: &[(&str, i64)]) -> String {
    let rows = lines.iter().map(|(document, amount)| format!("{document},{amount}\n"));
    std::iter::once("document,amount\n".to_owned()).chain(rows).collect()
}

fn counts(documents: &[(&str, usize)]) -> BTreeMap<String, usize> {
    documents.iter().map(|(name, count)| ((*name).to_owned(), *count)).collect()
}

/// Một dòng sai (kiểu dữ liệu, kiểm của module, kiểm cả nhóm, hay lúc ghi) thì cả chứng từ không vào; chứng từ khác vào đủ.
#[tokio::test]
async fn mot_dong_sai_thi_ca_nhom_khong_vao() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let lines = [
            ("A1", 1),
            ("A1", 2),
            ("bad", 1),
            ("bad", 13),
            ("bad", 2),
            ("even-1", 5),
            ("even-1", -5),
            ("even-2", 5),
            ("even-2", -4),
            ("taken", 1),
            ("taken", 2),
            ("taken", 3),
            ("Z9", 7),
        ];
        let follows = "import_group_refused".to_owned();
        let checked = [
            (4, Value::Null, follows.clone()),
            (5, json!("amount"), "unlucky".to_owned()),
            (6, Value::Null, follows.clone()),
            (9, Value::Null, "books.unbalanced".to_owned()),
            (10, Value::Null, follows.clone()),
        ];
        let (import, errors) = bench.import("&dry_run=true", csv(&lines)).await;
        assert_eq!((&import["status"], &import["rows_failed"]), (&json!("succeeded"), &json!(5)));
        assert_eq!(errors, checked);
        assert!(bench.saved().await.is_empty());

        let (import, errors) = bench.import("", csv(&lines)).await;
        let numbers = ["rows_read", "rows_valid", "rows_failed", "rows_written"];
        assert_eq!(numbers.map(|name| import[name].as_i64().unwrap()), [13, 5, 8, 5], "{import}");
        let taken = [
            (11, Value::Null, "books.number_taken".to_owned()),
            (12, Value::Null, follows.clone()),
            (13, Value::Null, follows),
        ];
        let mut expected = checked.to_vec();
        expected.extend(taken);
        let mut errors = errors;
        errors.sort_by_key(|(row, ..)| *row);
        assert_eq!(errors, expected);
        assert_eq!(bench.saved().await, counts(&[("A1", 2), ("Z9", 1), ("even-1", 2)]));
    })
    .await
    .unwrap();
}

/// Nhóm nằm vắt qua ranh giới lô (200 dòng) được ghi trong một transaction; lần ghi đó hỏng vì máy chủ thì chạy lại từ đầu nhóm, không thiếu,
/// không trùng.
#[tokio::test]
async fn nhom_vat_qua_ranh_gioi_lo_van_ghi_cung_nhau() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let mut lines: Vec<(&str, i64)> = (0..150).map(|n| ("first", n + 100)).collect();
        lines.extend((0..450).map(|n| ("long", n + 100)));
        lines.extend((0..200).map(|n| ("last", n + 100)));
        bench.trace.lock().unwrap().disk_full_on = Some("long".to_owned());
        let (import, errors) = bench.import("", csv(&lines)).await;
        assert_eq!(
            (&import["status"], &import["rows_written"]),
            (&json!("succeeded"), &json!(800))
        );
        assert!(errors.is_empty(), "{errors:?}");
        let expected = [("first", 150), ("long", 450), ("last", 200)];
        assert_eq!(bench.saved().await, counts(&expected));
        let writes = bench.trace.lock().unwrap().writes.clone();
        assert_eq!(writes, [counts(&expected[..2]), counts(&expected[2..])]);
    })
    .await
    .unwrap();
}

/// File không giữ các dòng của một nhóm cạnh nhau, thiếu số chứng từ, hay nhóm quá dài: cả lượt dừng, chưa ghi gì.
#[tokio::test]
async fn file_khong_giu_nhom_canh_nhau_thi_dung_truoc_khi_ghi() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let long: Vec<(&str, i64)> = std::iter::repeat_n(("A1", 1), 1001).collect();
        for (lines, code) in [
            (vec![("A1", 1), ("B2", 1), ("A1", 2)], "import_group_split"),
            (vec![("A1", 1), ("", 1), ("B2", 2)], "import_group_missing"),
            (long, "import_group_too_large"),
        ] {
            let (import, _) = bench.import("", csv(&lines)).await;
            assert_eq!(import["status"], "failed", "{import}");
            assert_eq!(import["error"]["code"], code, "{import}");
        }
        assert!(bench.saved().await.is_empty());
        assert!(bench.trace.lock().unwrap().writes.is_empty());
    })
    .await
    .unwrap();
}

/// Client thấy cột nhóm ở danh sách importer; cột nhóm không phải cột bắt buộc của importer thì chương trình không khởi động.
#[tokio::test]
async fn cot_nhom_duoc_khai_va_duoc_kiem() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let listed = bench.app.get("/api/v1/kernel/imports/importers").token("ada");
        let listed = listed.send().await.unwrap().json();
        assert_eq!(listed["data"][0]["grouped_by"], "document");
        let importer = Importer::new("books.documents", "Documents.", WRITE, &COLUMNS);
        let error = TestApp::builder(test)
            .module(Books { trace: Arc::default(), importer: importer.grouped_by("number") })
            .build()
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("groups its rows by `number`"), "{error}");
    })
    .await
    .unwrap();
}
