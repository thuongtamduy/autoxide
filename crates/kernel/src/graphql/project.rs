// Chiếu tài liệu OpenAPI (đã dựng xong lúc khởi động) thành schema GraphQL `dynamic`.
//
// - Mỗi operation JSON của module thành một field: `GET` vào `Query`, còn lại vào `Mutation`; tên field là
//   `operationId` (giữ `snake_case`). Tham số path / query thành đối số; header `Idempotency-Key`, `If-Match`
//   (và header riêng như `Cart-Token`) thành đối số `idempotency_key`, `if_match`…; thân JSON thành đối số `input`;
//   lệnh cần duyệt (`x-approval`) có thêm `approval` (header `Autoxide-Approval`).
// - Kiểu kết quả: `Data<T>` → `T`; `Page<T>` → connection Relay (`first` / `after` thay `limit` / `cursor`);
//   `204` → `Boolean`. Schema JSON có `properties` (tên hợp lệ GraphQL) thành kiểu object; phần không biểu diễn
//   được gọn (oneOf nhiều nhánh, map, object không thuộc tính) thành scalar `JSON` — không mất dữ liệu.
// - Field kết quả đều nullable (trừ khung connection): field lỗi thành `null` kèm lỗi, field khác vẫn trả.
//
// Giá trị trong lúc chạy là `serde_json::Value` của thân REST, mượn (không chép) xuống từng tầng field.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_graphql::dynamic::{
    Field, FieldFuture, InputObject, InputValue, Object, Scalar, Schema, TypeRef,
};
use axum::http::Method;
use serde_json::Value as Json;

mod fields;

use fields::{page_info, property_field};

use super::GraphqlSetup;
use super::execute::{Arg, Operation, Place, ResultKind};
use super::shape::{Shape, free_name, pascal, sanitize, valid_name};

// Scalar cho phần không biểu diễn gọn bằng kiểu GraphQL: giá trị JSON nguyên dạng.
pub(super) const JSON_SCALAR: &str = "JSON";
// Số nguyên 64 bit (tiền theo đơn vị nhỏ nhất vượt `Int` 32 bit của GraphQL).
pub(super) const INT64: &str = "Int64";
pub(super) const PAGE_INFO: &str = "PageInfo";
// Tên đã dùng sẵn, không cấp cho kiểu sinh ra.
const RESERVED: [&str; 10] = [
    "Query",
    "Mutation",
    "Subscription",
    PAGE_INFO,
    JSON_SCALAR,
    INT64,
    "String",
    "Int",
    "Float",
    "Boolean",
];

// Kết quả chiếu: schema và các khai báo không dùng được (quan hệ sai tên…), để lệnh sinh `docs/schema.graphql`
// báo lỗi thay vì bỏ qua im lặng.
pub(crate) struct Projected {
    pub(crate) schema: Schema,
    pub(crate) problems: Vec<String>,
}

// Dựng schema từ `document` (OpenAPI dạng JSON). Chỉ operation dưới `/api/v1/<module>` của `modules` (đúng các
// route mà router con của GraphQL chạy được).
pub(crate) fn project(
    document: &Json,
    modules: &[&str],
    setup: &GraphqlSetup,
) -> Result<Projected, String> {
    let empty = serde_json::Map::new();
    let components =
        document.pointer("/components/schemas").and_then(Json::as_object).unwrap_or(&empty);
    let mut projector = Projector::new(components);
    let mut operations: Vec<Operation> = Vec::new();
    let mut problems = Vec::new();
    if let Some(paths) = document.get("paths").and_then(Json::as_object) {
        for (path, item) in paths {
            if !served(path, modules) {
                continue;
            }
            let Some(item) = item.as_object() else { continue };
            for (method, operation) in item {
                if let Some(operation) = projector.operation(path, method, operation) {
                    operations.push(operation);
                }
            }
        }
    }
    // Tên field trùng (không xảy ra khi `http::lint` xanh): giữ bản đầu, ghi vấn đề.
    let mut seen = HashSet::new();
    operations.retain(|operation| {
        let fresh = seen.insert(operation.id.clone());
        if !fresh {
            problems.push(format!("operationId `{}` is used twice", operation.id));
        }
        fresh
    });
    operations.sort_by(|a, b| a.id.cmp(&b.id));
    let operations: Vec<Arc<Operation>> = operations.into_iter().map(Arc::new).collect();
    let by_id: HashMap<&str, Arc<Operation>> =
        operations.iter().map(|operation| (operation.id.as_str(), operation.clone())).collect();
    for (module, relation) in &setup.relations {
        if let Err(problem) = projector.relation(relation, &by_id) {
            problems.push(format!(
                "module `{module}`: GraphQL relation `{}.{}`: {problem}",
                relation.on, relation.field
            ));
        }
    }

    let mut query = Object::new("Query").description(
        "Reads: one field per `GET` operation of the REST API (`operationId`). Each runs the REST handler with \
         your credentials.",
    );
    let mut mutation = Object::new("Mutation").description(
        "Writes: one field per `POST` / `PUT` / `PATCH` / `DELETE` operation of the REST API (`operationId`), \
         run one after the other in the order selected.",
    );
    let (mut reads, mut writes) = (0usize, 0usize);
    for operation in &operations {
        let field = projector.root_field(operation.clone());
        if operation.method == Method::GET {
            query = query.field(field);
            reads += 1;
        } else {
            mutation = mutation.field(field);
            writes += 1;
        }
    }
    if reads == 0 {
        // Schema GraphQL cần ít nhất một field đọc (bản dựng không module nào, như vài test của kernel).
        query = query.field(Field::new("api_version", TypeRef::named_nn(TypeRef::STRING), |_| {
            FieldFuture::from_value(Some(async_graphql::Value::from("v1")))
        }));
    }
    let mut builder = Schema::build("Query", (writes > 0).then_some("Mutation"), None)
        .register(query)
        .register(
            Scalar::new(JSON_SCALAR)
                .description("Any JSON value, as the REST API returns or accepts it."),
        )
        .register(
            Scalar::new(INT64)
                .description("A whole number up to 64 bits (money is in the smallest unit of its currency).")
                .validator(|value| matches!(value, async_graphql::Value::Number(number) if number.is_i64() || number.is_u64())),
        )
        .register(page_info())
        .limit_complexity(setup.config.max_complexity)
        // Gợi ý "Did you mean" tính khoảng cách chữ từ mỗi field lạ tới mọi field của kiểu (hàng trăm): một query đầy
        // tên lạ tốn hàng giây CPU (phát hiện khi kiểm độc lập). Lỗi vẫn nêu field lạ; danh sách field có ở OpenAPI.
        .disable_suggestions();
    if writes > 0 {
        builder = builder.register(mutation);
    }
    if setup.config.introspection {
        builder = builder.extension(super::introspection::IntrospectionBudget);
    } else {
        builder = builder.disable_introspection();
    }
    for object in projector.objects.into_values() {
        builder = builder.register(object);
    }
    for input in projector.inputs {
        builder = builder.register(input);
    }
    let schema =
        builder.finish().map_err(|error| format!("the GraphQL schema is invalid: {error}"))?;
    Ok(Projected { schema, problems })
}

// `path` thuộc một module mà router con của GraphQL phục vụ.
fn served(path: &str, modules: &[&str]) -> bool {
    let Some(rest) =
        path.strip_prefix(crate::http::API_PREFIX).and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    let module = rest.split('/').next().unwrap_or_default();
    modules.contains(&module)
}

// Dạng gọn của một schema JSON sau khi bỏ lớp `null` (`type: [X, "null"]`, `oneOf: [X, {type: null}]`).
enum Kind<'d> {
    Ref(&'d str),
    Object(&'d serde_json::Map<String, Json>),
    Array(Option<&'d Json>),
    Scalar(&'static str),
    Json,
}

struct Projector<'d> {
    components: &'d serde_json::Map<String, Json>,
    // Nội dung (JSON) của schema object có tên → tên: schema viết lồng (vd phần tử của `Page_X`) trùng một
    // schema có tên thì dùng lại kiểu đó.
    by_content: HashMap<String, &'d str>,
    output_names: HashMap<&'d str, String>,
    input_names: HashMap<&'d str, String>,
    taken: HashSet<String>,
    objects: BTreeMap<String, Object>,
    inputs: Vec<InputObject>,
    connections: HashSet<String>,
}

impl<'d> Projector<'d> {
    fn new(components: &'d serde_json::Map<String, Json>) -> Self {
        let mut projector = Projector {
            components,
            by_content: HashMap::new(),
            output_names: HashMap::new(),
            input_names: HashMap::new(),
            taken: RESERVED.iter().map(|name| (*name).to_owned()).collect(),
            objects: BTreeMap::new(),
            inputs: Vec::new(),
            connections: HashSet::new(),
        };
        for (name, schema) in components {
            if matches!(projector.kind(schema).0, Kind::Object(_)) {
                projector.by_content.entry(schema.to_string()).or_insert(name.as_str());
            }
        }
        projector
    }

    // Phân loại `schema`; phần tử thứ hai: giá trị có thể là `null`.
    fn kind(&self, schema: &'d Json) -> (Kind<'d>, bool) {
        let Some(map) = schema.as_object() else { return (Kind::Json, true) };
        if let Some(reference) = map.get("$ref").and_then(Json::as_str) {
            return match reference.strip_prefix("#/components/schemas/") {
                Some(name) if self.components.contains_key(name) => (Kind::Ref(name), false),
                _ => (Kind::Json, true),
            };
        }
        for combinator in ["oneOf", "anyOf"] {
            if let Some(branches) = map.get(combinator).and_then(Json::as_array) {
                let real: Vec<&Json> = branches.iter().filter(|branch| !is_null(branch)).collect();
                let nullable = real.len() < branches.len();
                return match real.as_slice() {
                    [only] => {
                        let (kind, inner) = self.kind(only);
                        (kind, nullable || inner)
                    }
                    _ => (Kind::Json, true),
                };
            }
        }
        if let Some(parts) = map.get("allOf").and_then(Json::as_array) {
            return match parts.as_slice() {
                [only] => self.kind(only),
                _ => (Kind::Json, true),
            };
        }
        let (kind, nullable) = match map.get("type") {
            Some(Json::String(kind)) => (kind.as_str(), false),
            Some(Json::Array(kinds)) => {
                let real: Vec<&str> =
                    kinds.iter().filter_map(Json::as_str).filter(|kind| *kind != "null").collect();
                match real.as_slice() {
                    [only] => (*only, real.len() < kinds.len()),
                    _ => return (Kind::Json, true),
                }
            }
            _ if map.contains_key("properties") => ("object", false),
            _ => return (Kind::Json, true),
        };
        let format = map.get("format").and_then(Json::as_str);
        let kind = match kind {
            "string" if format == Some("uuid") => Kind::Scalar(TypeRef::ID),
            "string" => Kind::Scalar(TypeRef::STRING),
            "integer" if format == Some("int32") => Kind::Scalar(TypeRef::INT),
            "integer" => Kind::Scalar(INT64),
            "number" => Kind::Scalar(TypeRef::FLOAT),
            "boolean" => Kind::Scalar(TypeRef::BOOLEAN),
            "array" => Kind::Array(map.get("items")),
            "object" => match map.get("properties").and_then(Json::as_object) {
                // Map tự do (`additionalProperties`) hay tên thuộc tính không hợp lệ GraphQL: giữ nguyên JSON để
                // không mất khoá nào.
                Some(properties)
                    if !properties.is_empty()
                        && properties.keys().all(|name| valid_name(name))
                        && map
                            .get("additionalProperties")
                            .is_none_or(|extra| extra == &Json::Bool(false)) =>
                {
                    Kind::Object(properties)
                }
                _ => Kind::Json,
            },
            _ => Kind::Json,
        };
        (kind, nullable)
    }

    fn component(&self, name: &str) -> Option<&'d Json> {
        self.components.get(name)
    }

    // Kiểu kết quả của `schema`; object viết lồng đặt tên theo `preferred`.
    fn output(&mut self, schema: &'d Json, preferred: &str) -> Shape {
        match self.kind(schema).0 {
            Kind::Ref(name) => self.output_ref(name),
            Kind::Object(properties) => {
                match self.by_content.get(schema.to_string().as_str()).copied() {
                    Some(name) => self.output_ref(name),
                    None => {
                        let name = self.unique(preferred);
                        self.output_object(&name, schema, properties);
                        Shape::Object(name)
                    }
                }
            }
            Kind::Array(items) => {
                let item = match items {
                    Some(items) => self.output(items, &format!("{preferred}Item")),
                    None => Shape::Scalar(JSON_SCALAR),
                };
                Shape::List(Box::new(item))
            }
            Kind::Scalar(name) => Shape::Scalar(name),
            Kind::Json => Shape::Scalar(JSON_SCALAR),
        }
    }

    fn output_ref(&mut self, name: &'d str) -> Shape {
        if let Some(existing) = self.output_names.get(name) {
            return Shape::Object(existing.clone());
        }
        let Some(schema) = self.component(name) else { return Shape::Scalar(JSON_SCALAR) };
        match self.kind(schema).0 {
            Kind::Object(properties) => {
                let graphql = self.unique(name);
                // Ghi tên TRƯỚC khi dựng field: schema tự tham chiếu (cây danh mục) không lặp vô hạn.
                self.output_names.insert(name, graphql.clone());
                self.output_object(&graphql, schema, properties);
                Shape::Object(graphql)
            }
            _ => self.output(schema, name),
        }
    }

    fn output_object(
        &mut self,
        name: &str,
        schema: &'d Json,
        properties: &'d serde_json::Map<String, Json>,
    ) {
        let mut object = Object::new(name);
        if let Some(description) = description(schema) {
            object = object.description(description);
        }
        for (property, value) in properties {
            let shape = self.output(value, &format!("{name}{}", pascal(property)));
            let mut field = property_field(property, shape);
            if let Some(description) = description(value) {
                field = field.description(description);
            }
            object = object.field(field);
        }
        self.objects.insert(name.to_owned(), object);
    }

    // Kiểu đầu vào của `schema` (thân request); object viết lồng đặt tên theo `preferred`.
    fn input(&mut self, schema: &'d Json, preferred: &str) -> Shape {
        match self.kind(schema).0 {
            Kind::Ref(name) => {
                if let Some(existing) = self.input_names.get(name) {
                    return Shape::Object(existing.clone());
                }
                let Some(target) = self.component(name) else { return Shape::Scalar(JSON_SCALAR) };
                match self.kind(target).0 {
                    Kind::Object(properties) => {
                        let graphql = self.unique(&format!("{name}Input"));
                        self.input_names.insert(name, graphql.clone());
                        self.input_object(&graphql, target, properties);
                        Shape::Object(graphql)
                    }
                    _ => self.input(target, name),
                }
            }
            Kind::Object(properties) => {
                let name = self.unique(preferred);
                self.input_object(&name, schema, properties);
                Shape::Object(name)
            }
            Kind::Array(items) => {
                let item = match items {
                    Some(items) => self.input(items, &format!("{preferred}Item")),
                    None => Shape::Scalar(JSON_SCALAR),
                };
                Shape::List(Box::new(item))
            }
            Kind::Scalar(name) => Shape::Scalar(name),
            Kind::Json => Shape::Scalar(JSON_SCALAR),
        }
    }

    fn input_object(
        &mut self,
        name: &str,
        schema: &'d Json,
        properties: &'d serde_json::Map<String, Json>,
    ) {
        let required: HashSet<&str> = schema
            .get("required")
            .and_then(Json::as_array)
            .map(|names| names.iter().filter_map(Json::as_str).collect())
            .unwrap_or_default();
        let mut object = InputObject::new(name);
        if let Some(description) = description(schema) {
            object = object.description(description);
        }
        for (property, value) in properties {
            let base = name.strip_suffix("Input").unwrap_or(name);
            let shape = self.input(value, &format!("{base}{}Input", pascal(property)));
            let non_null = required.contains(property.as_str()) && !self.kind(value).1;
            let mut field = InputValue::new(property, shape.type_ref(non_null));
            if let Some(description) = description(value) {
                field = field.description(description);
            }
            object = object.field(field);
        }
        self.inputs.push(object);
    }

    // Tên kiểu chưa dùng, hợp lệ GraphQL, gần `preferred` nhất.
    fn unique(&mut self, preferred: &str) -> String {
        let mut base: String = preferred
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect();
        if base.is_empty()
            || base.starts_with(|c: char| c.is_ascii_digit())
            || base.starts_with("__")
        {
            base.insert(0, 'T');
        }
        let mut name = base.clone();
        let mut counter = 2;
        while self.taken.contains(&name) {
            name = format!("{base}{counter}");
            counter += 1;
        }
        self.taken.insert(name.clone());
        name
    }

    // Một operation của OpenAPI thành mô tả field; `None` khi không chiếu được (không phải JSON, phương thức lạ).
    fn operation(&mut self, path: &str, method: &str, operation: &'d Json) -> Option<Operation> {
        let method = match method {
            "get" => Method::GET,
            "post" => Method::POST,
            "put" => Method::PUT,
            "patch" => Method::PATCH,
            "delete" => Method::DELETE,
            _ => return None,
        };
        let id = operation.get("operationId").and_then(Json::as_str).filter(|id| valid_name(id))?;
        let pascal_id = pascal(id);
        let result = self.result(operation, &pascal_id)?;
        let mut args: Vec<Arg> = Vec::new();
        let mut names: HashSet<String> = HashSet::new();
        let paged = matches!(result, ResultKind::Page(_));
        for parameter in operation.get("parameters").and_then(Json::as_array).into_iter().flatten()
        {
            let (Some(wire), Some(place)) = (
                parameter.get("name").and_then(Json::as_str),
                parameter.get("in").and_then(Json::as_str),
            ) else {
                continue;
            };
            let required = parameter.get("required").and_then(Json::as_bool).unwrap_or(false);
            let schema = parameter.get("schema").unwrap_or(&Json::Null);
            let (place, name, shape) = match place {
                "path" => (
                    Place::Path,
                    wire.to_owned(),
                    self.input(schema, &format!("{pascal_id}{}", pascal(wire))),
                ),
                "query" if paged && wire == "limit" => {
                    (Place::Query, "first".to_owned(), Shape::Scalar(TypeRef::INT))
                }
                "query" if paged && wire == "cursor" => {
                    (Place::Query, "after".to_owned(), Shape::Scalar(TypeRef::STRING))
                }
                "query" => (
                    Place::Query,
                    wire.to_owned(),
                    self.input(schema, &format!("{pascal_id}{}", pascal(wire))),
                ),
                "header" => match header_argument(wire, method != Method::GET) {
                    Some(name) => (Place::Header, name, Shape::Scalar(TypeRef::STRING)),
                    None => continue,
                },
                _ => continue,
            };
            // Danh sách trong query string không có quy ước chung ở REST: bỏ (chưa endpoint nào có).
            if matches!(shape, Shape::List(_))
                || matches!(&shape, Shape::Object(_)) && place != Place::Path
            {
                continue;
            }
            let name = free_name(sanitize(&name), &mut names);
            let mut description =
                parameter.get("description").and_then(Json::as_str).map(str::to_owned);
            if place == Place::Query && paged && (wire == "limit" || wire == "cursor") {
                description = Some(if wire == "limit" {
                    "How many items to return (the REST `limit`).".to_owned()
                } else {
                    "Where to continue: the `endCursor` of the previous page (the REST `cursor`)."
                        .to_owned()
                });
            }
            args.push(Arg {
                name,
                wire: wire.to_owned(),
                place,
                shape,
                required: required || place == Place::Path,
                description,
            });
        }
        // Lệnh ghi luôn có `idempotency_key`, kể cả khi bản dựng không có kho idempotency (OpenAPI khi đó không
        // khai header): schema không đổi theo cấu hình; REST bỏ qua header như thường.
        if method != Method::GET
            && !args.iter().any(|arg| arg.wire.eq_ignore_ascii_case("idempotency-key"))
        {
            let name = free_name("idempotency_key".to_owned(), &mut names);
            args.push(Arg {
                name,
                wire: "idempotency-key".to_owned(),
                place: Place::Header,
                shape: Shape::Scalar(TypeRef::STRING),
                required: false,
                description: Some(
                    "Your key for this write (the `Idempotency-Key` header): sending it again with the same \
                     key answers what the first call answered."
                        .to_owned(),
                ),
            });
        }
        if operation.get("x-approval").is_some() {
            let name = free_name("approval".to_owned(), &mut names);
            args.push(Arg {
                name,
                wire: crate::ops::approvals::APPROVAL_HEADER.as_str().to_owned(),
                place: Place::Header,
                shape: Shape::Scalar(TypeRef::ID),
                required: false,
                description: Some(
                    "When called by an AI agent: the id of the approved request (the `Autoxide-Approval` \
                     header). Send it with the same arguments and `idempotency_key` as the first call."
                        .to_owned(),
                ),
            });
        }
        if let Some(body) = operation.get("requestBody") {
            let schema = body.pointer("/content/application~1json/schema")?;
            let shape = self.input(schema, &format!("{pascal_id}Input"));
            let required = body.get("required").and_then(Json::as_bool).unwrap_or(false);
            let name = free_name("input".to_owned(), &mut names);
            args.push(Arg {
                name,
                wire: String::new(),
                place: Place::Body,
                shape,
                required,
                description: body.get("description").and_then(Json::as_str).map(str::to_owned),
            });
        }
        let summary = operation.get("summary").and_then(Json::as_str).unwrap_or_default();
        let details = operation.get("description").and_then(Json::as_str).unwrap_or_default();
        let permissions: Vec<&str> = operation
            .get("x-permissions")
            .and_then(Json::as_array)
            .map(|list| list.iter().filter_map(Json::as_str).collect())
            .unwrap_or_default();
        let mut description = format!("{summary}\n\n{details}").trim().to_owned();
        description.push_str(&format!("\n\nREST: `{} {path}`.", method.as_str()));
        if !permissions.is_empty() {
            description.push_str(&format!(" Permission: `{}`.", permissions.join("` or `")));
        }
        let deprecated = operation.get("deprecated").and_then(Json::as_bool).unwrap_or(false);
        Some(Operation {
            id: id.to_owned(),
            method,
            path: path.to_owned(),
            args,
            result,
            description,
            deprecated,
        })
    }

    // Kiểu kết quả theo response thành công đầu tiên (202 của lệnh chờ duyệt chỉ dùng khi không có mã nào khác).
    fn result(&mut self, operation: &'d Json, pascal_id: &str) -> Option<ResultKind> {
        let responses = operation.get("responses")?.as_object()?;
        let mut codes: Vec<&String> =
            responses.keys().filter(|code| code.starts_with('2')).collect();
        codes.sort_by_key(|code| (code.as_str() == "202", code.as_str()));
        let response = responses.get(codes.first()?.as_str())?;
        let Some(content) = response.get("content").and_then(Json::as_object) else {
            return Some(ResultKind::Empty);
        };
        let schema = content.get("application/json")?.get("schema")?;
        let (schema, ref_name) = match self.kind(schema).0 {
            Kind::Ref(name) => (self.component(name)?, Some(name)),
            _ => (schema, None),
        };
        let properties = schema.get("properties").and_then(Json::as_object);
        let keys: Vec<&str> =
            properties.map(|map| map.keys().map(String::as_str).collect()).unwrap_or_default();
        let base = ref_name.map_or_else(|| pascal_id.to_owned(), str::to_owned);
        match (properties, keys.as_slice()) {
            (Some(properties), ["data", "pagination"]) => {
                let items = properties.get("data")?.get("items")?;
                let item_name = base.strip_prefix("Page_").unwrap_or(&base).to_owned();
                let item = self.output(items, &item_name);
                self.connection(&item);
                Some(ResultKind::Page(item))
            }
            (Some(properties), ["data"]) => {
                let data_name = base.strip_prefix("Data_").unwrap_or(&base).to_owned();
                Some(ResultKind::Data(self.output(properties.get("data")?, &data_name)))
            }
            _ => Some(ResultKind::Whole(match ref_name {
                Some(name) => self.output_ref(name),
                None => self.output(schema, &format!("{pascal_id}Result")),
            })),
        }
    }
}

fn is_null(schema: &Json) -> bool {
    schema.get("type").and_then(Json::as_str) == Some("null")
}

fn description(schema: &Json) -> Option<String> {
    schema.get("description").and_then(Json::as_str).map(str::to_owned)
}

// Header nào thành đối số: khoá idempotency, điều kiện ghi, token riêng của endpoint (`Cart-Token`). Ngôn ngữ đi
// theo request GraphQL; header của tải file / luồng sự kiện không áp dụng.
// `If-None-Match` là điều kiện của lệnh ghi (`*`: chưa có bản ghi); ở lệnh đọc nó chỉ phục vụ cache.
fn header_argument(wire: &str, writes: bool) -> Option<String> {
    let lower = wire.to_ascii_lowercase();
    match lower.as_str() {
        "if-none-match" if writes => Some("if_none_match".to_owned()),
        "accept-language" | "if-none-match" | "if-modified-since" | "if-range" | "range"
        | "last-event-id" => None,
        _ => Some(lower.replace('-', "_")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_thanh_doi_so() {
        assert_eq!(header_argument("Idempotency-Key", true).as_deref(), Some("idempotency_key"));
        assert_eq!(header_argument("Accept-Language", true), None);
        assert_eq!(header_argument("If-None-Match", true).as_deref(), Some("if_none_match"));
        assert_eq!(header_argument("If-None-Match", false), None);
    }

    #[test]
    fn bo_lop_null_va_doan_kieu() {
        let components = serde_json::Map::new();
        let projector = Projector::new(&components);
        let nullable = serde_json::json!({"type": ["integer", "null"], "format": "int64"});
        assert!(matches!(projector.kind(&nullable), (Kind::Scalar(INT64), true)));
        let uuid = serde_json::json!({"type": "string", "format": "uuid"});
        assert!(matches!(projector.kind(&uuid), (Kind::Scalar("ID"), false)));
        let map = serde_json::json!({"type": "object", "additionalProperties": {"type": "string"}});
        assert!(matches!(projector.kind(&map), (Kind::Json, _)));
        let one_of = serde_json::json!({"oneOf": [{"type": "string"}, {"type": "null"}]});
        assert!(matches!(projector.kind(&one_of), (Kind::Scalar("String"), true)));
    }
}
