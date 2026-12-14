//! Trần số phần tử mảng của thân JSON (`Validate::MAX_ITEMS`): đúng trần qua, trần + 1 bị từ chối với
//! `too_many_items` nêu đúng mảng (kể cả mảng lồng nhau), kiểu khai `#[validate(max_items = N)]` nhận mảng dài hơn
//! và OpenAPI của nó có `x-max-items`; tool MCP cùng kiểu đầu vào chịu cùng trần.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{DEFAULT_MAX_ITEMS, Routes, Schema, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde::Deserialize;
use serde_json::{Value, json};

/// Tags, and groups of items.
#[derive(Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct Tagged {
    tags: Vec<String>,
    #[serde(default)]
    groups: Vec<Group>,
}

/// A group of items.
#[derive(Deserialize, Schema)]
#[serde(deny_unknown_fields)]
struct Group {
    items: Vec<u32>,
}

/// Tags and a matrix, without nested schema types (an MCP tool input).
#[derive(Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct Plain {
    tags: Vec<String>,
    #[serde(default)]
    matrix: Vec<Vec<u32>>,
}

/// Rows of a bulk import.
// Ngoại lệ mẫu: import hàng loạt nhận tới 5 000 dòng mỗi request.
#[derive(Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 5000)]
struct Rows {
    rows: Vec<u32>,
}

/// Count the tags.
#[endpoint(post, path = "/tags", public, request_body = Tagged, responses((status = 200, description = "Counted.", body = String)))]
async fn count_tags(ValidJson(input): ValidJson<Tagged>) -> String {
    let items: usize = input.groups.iter().map(|group| group.items.len()).sum();
    (input.tags.len() + items).to_string()
}

/// Import rows.
#[endpoint(post, path = "/rows", public, request_body = Rows, responses((status = 200, description = "Imported.", body = String)))]
async fn import_rows(ValidJson(input): ValidJson<Rows>) -> String {
    input.rows.len().to_string()
}

/// Import rows; the body is optional.
#[endpoint(post, path = "/maybe-rows", public, request_body = Rows, responses((status = 200, description = "Imported.", body = String)))]
async fn maybe_import_rows(body: Option<ValidJson<Rows>>) -> String {
    body.map_or(0, |ValidJson(input)| input.rows.len()).to_string()
}

struct Bulk;

impl Module for Bulk {
    fn manifest(&self) -> Manifest {
        Manifest::new("bulk", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let routes: Routes = routes![count_tags, import_rows, maybe_import_rows];
        context.routes(routes)?;
        context.tools(vec![
            Tool::new(
                "tags",
                "Count tags.",
                |_: TenantContext, _: Principal, input: Plain| async move {
                    Ok(input.tags.len() + input.matrix.len())
                },
            )
            .for_any_signed_in(),
            Tool::new(
                "rows",
                "Import rows.",
                |_: TenantContext, _: Principal, input: Rows| async move { Ok(input.rows.len()) },
            )
            .for_any_signed_in(),
        ])?;
        Ok(())
    }
}

fn tags(count: usize) -> Vec<String> {
    vec!["t".to_owned(); count]
}

async fn post(app: &TestApp, path: &str, body: Value) -> (StatusCode, Value) {
    let answer = app.post(path).json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

fn assert_too_many(status: StatusCode, problem: &Value, field: &str, max: usize) {
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    assert_eq!(problem["code"], "too_many_items", "{problem}");
    assert_eq!(problem["errors"][0]["field"], field, "{problem}");
    assert_eq!(problem["errors"][0]["code"], "max_items", "{problem}");
    let detail = problem["detail"].as_str().unwrap();
    assert!(detail.contains(&format!("`{field}` has more than {max} items")), "{detail}");
}

#[tokio::test]
async fn dung_tran_qua_tran_cong_mot_bi_tu_choi_ke_ca_mang_long_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Bulk).build().await.unwrap();
        let max = DEFAULT_MAX_ITEMS;

        let (status, body) = post(&app, "/api/v1/bulk/tags", json!({"tags": tags(max)})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, problem) =
            post(&app, "/api/v1/bulk/tags", json!({"tags": tags(max + 1)})).await;
        assert_too_many(status, &problem, "tags", max);

        // Mảng lồng nhau: mỗi mảng đếm riêng, lỗi nêu đường tới đúng mảng vượt trần.
        let full = json!({"items": vec![1; max]});
        let (status, body) =
            post(&app, "/api/v1/bulk/tags", json!({"tags": [], "groups": [full, full]})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let over = json!({"items": vec![1; max + 1]});
        let (status, problem) =
            post(&app, "/api/v1/bulk/tags", json!({"tags": [], "groups": [full, over]})).await;
        assert_too_many(status, &problem, "groups[1].items", max);

        // Trần chặn TRƯỚC khi đọc thành kiểu: mảng dài ở trường lạ cũng bị từ chối vì số phần tử.
        let (status, problem) =
            post(&app, "/api/v1/bulk/tags", json!({"tags": [], "extra": vec![0; max + 1]})).await;
        assert_too_many(status, &problem, "extra", max);

        // Object đếm số khoá theo cùng trần (map, giá trị JSON tự do).
        let map: serde_json::Map<String, Value> =
            (0..=max).map(|index| (format!("k{index}"), json!(index))).collect();
        let (status, problem) =
            post(&app, "/api/v1/bulk/tags", json!({"tags": [], "extra": map})).await;
        assert_too_many(status, &problem, "extra", max);

        // Bản dịch tiếng Việt.
        let answer = app
            .post("/api/v1/bulk/tags")
            .header("accept-language", "vi")
            .json(json!({"tags": tags(max + 1)}))
            .send()
            .await
            .unwrap();
        let problem = answer.json();
        assert_eq!(problem["code"], "too_many_items");
        assert!(problem["detail"].as_str().unwrap().contains("phần tử"), "{problem}");
        assert_eq!(problem["errors"][0]["detail"], format!("có hơn {max} phần tử"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kieu_khai_ngoai_le_nhan_mang_dai_hon_va_openapi_neu_tran() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Bulk).build().await.unwrap();

        let (status, body) =
            post(&app, "/api/v1/bulk/rows", json!({"rows": vec![1; DEFAULT_MAX_ITEMS + 1]})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = post(&app, "/api/v1/bulk/rows", json!({"rows": vec![1; 5000]})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, problem) =
            post(&app, "/api/v1/bulk/rows", json!({"rows": vec![1; 5001]})).await;
        assert_too_many(status, &problem, "rows", 5000);

        // Tài liệu: chỉ endpoint có trần khác mặc định mang `x-max-items` (mặc định nêu ở phần Conventions).
        let document = serde_json::to_value(app.openapi()).unwrap();
        let paths = &document["paths"];
        assert_eq!(paths["/api/v1/bulk/rows"]["post"]["x-max-items"], json!(5000));
        assert!(paths["/api/v1/bulk/tags"]["post"].get("x-max-items").is_none());
        assert_eq!(paths["/api/v1/bulk/maybe-rows"]["post"]["x-max-items"], json!(5000));
        let conventions = document["info"]["description"].as_str().unwrap();
        assert!(conventions.contains(&format!("at most {DEFAULT_MAX_ITEMS} items")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_chiu_cung_tran_voi_rest() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 1, &[]).module(Bulk).build().await.unwrap();
        let client = app.mcp("ada").await.unwrap();
        let max = DEFAULT_MAX_ITEMS;

        // `inputSchema` mang trần: mặc định ở `bulk.tags`, trần riêng ở `bulk.rows`.
        let tools = client.list_all_tools().await.unwrap();
        let schema = |name: &str| {
            tools
                .iter()
                .find(|tool| tool.name == name)
                .map(|tool| Value::from(tool.input_schema.clone()))
        };
        let tags_schema = schema("bulk.tags").unwrap();
        assert_eq!(tags_schema["properties"]["tags"]["maxItems"], json!(max), "{tags_schema}");
        assert_eq!(tags_schema["properties"]["matrix"]["items"]["maxItems"], json!(max));
        assert_eq!(tags_schema["maxProperties"], json!(max));
        assert_eq!(schema("bulk.rows").unwrap()["properties"]["rows"]["maxItems"], json!(5000));

        let ok = client.call_tool(tool("bulk.tags", json!({"tags": tags(max)}))).await.unwrap();
        assert_ne!(ok.is_error, Some(true), "{ok:?}");
        let over =
            client.call_tool(tool("bulk.tags", json!({"tags": tags(max + 1)}))).await.unwrap();
        assert_eq!(over.is_error, Some(true));
        let problem = over.structured_content.unwrap();
        assert_eq!(problem["code"], "too_many_items", "{problem}");
        assert_eq!(problem["errors"][0]["field"], "tags", "{problem}");
        let matrix = json!({"tags": [], "matrix": [vec![1; max], vec![1; max + 1]]});
        let over = client.call_tool(tool("bulk.tags", matrix)).await.unwrap();
        let problem = over.structured_content.unwrap();
        assert_eq!(problem["errors"][0]["field"], "matrix[1]", "{problem}");
        // Object đếm số khoá theo cùng trần như REST.
        let map: serde_json::Map<String, Value> =
            (0..=max).map(|index| (format!("k{index}"), json!(index))).collect();
        let over =
            client.call_tool(tool("bulk.tags", json!({"tags": [], "extra": map}))).await.unwrap();
        let problem = over.structured_content.unwrap();
        assert_eq!(problem["code"], "too_many_items", "{problem}");
        assert_eq!(problem["errors"][0]["field"], "extra", "{problem}");

        let rows = vec![1; max + 1];
        let wide = client.call_tool(tool("bulk.rows", json!({"rows": rows}))).await.unwrap();
        assert_ne!(wide.is_error, Some(true), "{wide:?}");
        let over = client.call_tool(tool("bulk.rows", json!({"rows": vec![1; 5001]}))).await;
        let problem = over.unwrap().structured_content.unwrap();
        assert_eq!(problem["code"], "too_many_items", "{problem}");
    })
    .await
    .unwrap();
}
