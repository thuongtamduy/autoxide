//! Đối số của một tool MCP không đọc được (sai kiểu, thiếu trường, trường lạ): câu lỗi nêu trường và thứ cần có, không
//! chép giá trị đã gửi — vào response cũng như vào log.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Validate;
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use autoxide_testkit::mcp::CallToolRequestParams;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::level_filters::LevelFilter;
use utoipa::ToSchema;

const ORDERS_WRITE: Permission = Permission::new("orders.write", "Place orders.");

#[derive(Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Buyer {
    name: String,
    age: u16,
}

#[derive(Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Line {
    sku: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
enum Channel {
    Web,
    Counter,
}

#[derive(Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Place {
    customer: String,
    quantity: u16,
    #[schema(inline)]
    buyer: Buyer,
    #[schema(inline)]
    lines: Vec<Line>,
    #[schema(inline)]
    channel: Channel,
    #[schema(value_type = Option<String>, format = Date)]
    born: Option<Date>,
    // Schema viết tay chỉ nêu mẫu ba chữ hoa: mã không có thật chỉ serde bắt, bằng câu trích lại mã.
    #[schema(value_type = Option<String>)]
    currency: Option<Currency>,
    labels: Option<HashMap<String, i32>>,
}

struct Orders;

impl Module for Orders {
    fn manifest(&self) -> Manifest {
        Manifest::new("orders", "").permissions([ORDERS_WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.tools(vec![
            Tool::new(
                "place",
                "Place an order.",
                |_: TenantContext, _: Principal, _: Place| async { Ok::<_, Error>(json!({})) },
            )
            .requires(ORDERS_WRITE),
        ])
    }
}

/// Nơi ghi log vào bộ nhớ, để test đọc lại.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn valid() -> Value {
    json!({
        "customer": "c", "quantity": 1, "buyer": {"name": "n", "age": 30},
        "lines": [{"sku": "a"}], "channel": "web"
    })
}

/// Các đối số sai: mỗi giá trị nhận ra được đều chứa `zzsecret` hay dãy số `912345678`.
fn cases() -> Vec<(Value, Vec<&'static str>)> {
    let with = |field: &str, value: Value| {
        let mut body = valid();
        body[field] = value;
        body
    };
    vec![
        // Sai kiểu ở gốc.
        (with("customer", json!(912345678)), vec!["customer"]),
        (with("quantity", json!("zzsecret@example.com")), vec!["quantity"]),
        // Quá dải của kiểu: chỉ serde thấy, và câu của nó trích con số.
        (with("quantity", json!(912345678)), vec!["quantity"]),
        // Trường lồng nhau.
        (with("buyer", json!({"name": "n", "age": "zzsecret"})), vec!["buyer.age"]),
        (with("buyer", json!({"name": "n", "age": 912345678})), vec!["buyer.age"]),
        (with("buyer", json!("zzsecret")), vec!["buyer"]),
        // Trong mảng.
        (with("lines", json!([{"sku": "a"}, {"sku": 912345678}])), vec!["lines[1].sku"]),
        (with("lines", json!(["zzsecret"])), vec!["lines[0]"]),
        // Enum lạ.
        (with("channel", json!("zzsecret")), vec!["channel"]),
        // Kiểu đọc bằng `Deserialize` viết tay.
        (with("born", json!("zzsecret")), vec!["born"]),
        (with("currency", json!("ZZS")), vec!["currency"]),
        // Trường lạ: tên giống tên trường được nêu, giá trị thì không.
        (with("note", json!("zzsecret")), vec!["body"]),
        (with("buyer", json!({"name": "n", "age": 1, "nick": "zzsecret"})), vec!["buyer"]),
        // Khoá là dữ liệu (trường lạ hay khoá của map): không nêu lại.
        (with("zzsecret@example.com", json!(1)), vec!["body"]),
        (with("labels", json!({"0912345678": "zzsecret"})), vec!["labels.*"]),
        // Khoá có dấu chấm vẫn là một khoá.
        (with("labels", json!({"nguyen.van.zzsecret": "x"})), vec!["labels.*"]),
        (with("labels", json!({"nguyen.van.zzsecret": 912345678912_i64})), vec!["labels.*"]),
        // Thiếu trường, cùng lúc với sai kiểu.
        (json!({"customer": 912345678}), vec!["buyer", "channel", "customer", "lines", "quantity"]),
    ]
}

#[tokio::test]
async fn loi_doi_so_cua_tool_khong_chep_gia_tri_da_gui() {
    TestDatabase::run(async |test| {
        let logs = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(LevelFilter::TRACE)
            .with_writer(logs.clone())
            .finish();
        // `#[tokio::test]` chạy một thread: log của server trong tiến trình cũng vào đây.
        let _guard = autoxide_testkit::thread_subscriber(subscriber);
        let app = TestApp::builder(test)
            .module(Orders)
            .user("clerk", 1, &["orders.write"])
            .build()
            .await
            .unwrap();
        let client = app.mcp("clerk").await.unwrap();

        for (arguments, expected) in cases() {
            let Value::Object(map) = arguments.clone() else { panic!("object") };
            let params = CallToolRequestParams::new("orders.place").with_arguments(map);
            let result = client.call_tool(params).await.unwrap();
            assert_eq!(result.is_error, Some(true), "{arguments}");
            let body = result.structured_content.clone().unwrap();
            assert_eq!(body["code"], "invalid_body", "{body}");
            let mut fields: Vec<&str> = body["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| error["field"].as_str().unwrap())
                .collect();
            fields.dedup();
            assert_eq!(fields, expected, "{body}");
            let answer = format!("{result:?}").to_lowercase();
            for sent in ["zzsecret", "912345678", "zzs`", "\"zzs\""] {
                assert!(!answer.contains(sent), "{sent} trong {answer}");
            }
        }

        // Câu lỗi nói đủ để sửa.
        let detail = async |arguments: Value, name: &str| {
            let Value::Object(map) = arguments else { panic!("object") };
            let params = CallToolRequestParams::new("orders.place").with_arguments(map);
            let body = client.call_tool(params).await.unwrap().structured_content.unwrap();
            let errors = body["errors"].as_array().unwrap();
            let found = errors.iter().find(|error| error["field"] == name);
            let found = found.unwrap_or_else(|| panic!("thiếu {name}: {body}"));
            found["detail"].as_str().unwrap().to_owned()
        };
        let mut body = valid();
        body["quantity"] = json!(912345678);
        assert_eq!(detail(body, "quantity").await, "is not valid: expected u16");
        let mut body = valid();
        body["channel"] = json!("phone");
        body["note"] = json!(1);
        assert_eq!(detail(body.clone(), "channel").await, "must be one of `web`, `counter`");
        assert!(detail(body, "body").await.contains("`note`"));

        let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap().to_lowercase();
        assert!(logs.contains(r#""route":"/mcp""#), "không bắt được log của request MCP");
        for sent in ["zzsecret", "912345678"] {
            assert!(!logs.contains(sent), "{sent} trong log");
        }
    })
    .await
    .unwrap();
}
