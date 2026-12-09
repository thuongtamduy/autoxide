//! Resource JSON Schema của MCP (`McpResource::schema`) khớp đúng schema cùng kiểu trong OpenAPI, kể cả kiểu con
//! (nhúng trong `$defs`): agent đọc một resource là đủ, và không bao giờ lệch với hợp đồng REST. Các module của binary
//! không khai resource schema nào, nên bài dùng module thử `shelf` có một endpoint và một resource cùng kiểu. Chạy
//! trên database gate đang chọn.

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, Schema, endpoint};
use autoxide_kernel::mcp::McpResource;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::unstable::mcp::SCHEMA_MIME;
use autoxide_testkit::mcp::{ReadResourceRequestParams, ResourceContents};
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

const SHELF_READ: Permission = Permission::new("shelf.read", "See shelf items.");

/// A label on a shelf item.
#[derive(Serialize, Schema)]
struct ShelfLabel {
    /// Shown on the item.
    name: String,
}

/// An item on the shelf.
#[derive(Serialize, Schema)]
struct ShelfItem {
    id: Uuid,
    /// Labels, in the order they were added.
    labels: Vec<ShelfLabel>,
}

/// Get the item on the shelf.
///
/// Requires `shelf.read`.
#[endpoint(
    get,
    path = "/item",
    permission = "shelf.read",
    responses((status = 200, description = "The item.", body = Data<ShelfItem>))
)]
async fn get_item(principal: Principal) -> Result<Data<ShelfItem>, Error> {
    principal.require(&SHELF_READ)?;
    Ok(Data { data: ShelfItem { id: Uuid::nil(), labels: Vec::new() } })
}

struct Shelf;

impl Module for Shelf {
    fn manifest(&self) -> Manifest {
        Manifest::new("shelf", "A shelf for the schema resource test.").permissions([SHELF_READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let routes: Routes = routes![get_item];
        context.routes(routes)?;
        context.mcp_resource(
            McpResource::schema::<ShelfItem>("schema/item", "JSON Schema of a shelf item.")
                .requires(SHELF_READ),
        )
    }
}

fn text(contents: &[ResourceContents]) -> String {
    match contents {
        [ResourceContents::TextResourceContents { text, .. }] => text.clone(),
        other => panic!("one text content expected: {other:?}"),
    }
}

/// `#/$defs/X` của resource về lại `#/components/schemas/X` của OpenAPI.
fn back_to_components(node: &mut Value) {
    match node {
        Value::Object(object) => {
            for (key, value) in object.iter_mut() {
                match value {
                    Value::String(target) if key == "$ref" => {
                        *target = target.replace("#/$defs/", "#/components/schemas/");
                    }
                    _ => back_to_components(value),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(back_to_components),
        _ => {}
    }
}

#[tokio::test]
async fn schema_resource_khop_openapi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("agent", 1, &["shelf.read"])
            .module(Shelf)
            .build()
            .await
            .unwrap();
        let agent = app.mcp("agent").await.unwrap();
        let listed = agent.list_all_resources().await.unwrap();
        let item =
            listed.iter().find(|resource| resource.uri == "autoxide://shelf/schema/item").unwrap();
        assert_eq!(item.mime_type.as_deref(), Some(SCHEMA_MIME));
        let read = agent
            .read_resource(ReadResourceRequestParams::new("autoxide://shelf/schema/item"))
            .await
            .unwrap();
        let mut schema: Value = serde_json::from_str(&text(&read.contents)).unwrap();
        let contract = serde_json::to_value(app.openapi()).unwrap();
        let components = &contract["components"]["schemas"];
        // Kiểu con nhúng trong `$defs` bằng đúng schema cùng tên trong OpenAPI.
        let defs = schema.as_object_mut().unwrap().remove("$defs").unwrap();
        assert!(defs.get("ShelfLabel").is_some(), "{defs}");
        for (name, nested) in defs.as_object().unwrap() {
            let mut nested = nested.clone();
            back_to_components(&mut nested);
            assert_eq!(&nested, &components[name], "nested schema {name}");
        }
        let object = schema.as_object_mut().unwrap();
        assert!(object.remove("$schema").is_some());
        assert_eq!(object.remove("title"), Some(Value::from("ShelfItem")));
        back_to_components(&mut schema);
        assert_eq!(schema, components["ShelfItem"]);
        agent.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
