// Introspection (`__schema`, `__type`) do thư viện tự trả lời từ schema, không gọi REST, nên không đi qua resolver
// của ta. Một field danh sách của introspection (`types`, `fields`…) trả cả schema (hàng nghìn kiểu, hàng nghìn
// field); viết nó — hay `__typename` bên trong nó — dưới nhiều alias thì mỗi alias một bản sao, và vài trăm bản sao
// đã là hàng trăm MB. Hai lớp:
// - trước khi chạy: một field introspection gốc mỗi request, và trong cây của nó mỗi field (kể cả `__typename`) chỉ
//   dưới một tên trả về;
// - trong khi chạy: extension `IntrospectionBudget` tính mỗi giá trị introspection dựng ra vào cùng ngân sách đầu ra
//   với field dữ liệu (`Caller::charge`), nên độ sâu hay schema lớn cũng không vượt được ngân sách.

use std::collections::HashMap;
use std::sync::Arc;

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
};
use async_graphql::parser::types::{ExecutableDocument, Field, Selection, SelectionSet};
use async_graphql::{ServerResult, Value};

use super::execute::{Caller, overrun_error};
use super::limits::escaped_len;
use super::shape::{PER_ENTRY, PER_VALUE};

// `true` khi query hỏi introspection nhiều lần: `__schema` hay `__type` ở gốc dưới hơn một tên trả về, hay một
// field trong cây introspection (kể cả `__typename`: alias nó trên mỗi field của schema cũng nhân kết quả) được viết
// dưới hai tên trả về khác nhau (sau khi mở fragment). Document đã gọn còn một operation (`prune`).
pub(crate) fn introspection_repeated(document: &ExecutableDocument) -> bool {
    let mut roots = Vec::new();
    for (_, operation) in document.operations.iter() {
        collect(document, &operation.node.selection_set.node, &mut roots, &mut Vec::new());
    }
    let introspection: Vec<&Field> = roots
        .into_iter()
        .filter(|field| matches!(field.name.node.as_str(), "__schema" | "__type"))
        .collect();
    // Mỗi field gốc (`__schema`, `__type`) dưới một tên trả về; cây của mỗi tên trả về xét riêng (hai field gốc khác
    // nhau trả hai kiểu khác nhau).
    let mut key_of: HashMap<&str, &str> = HashMap::new();
    let mut trees: HashMap<&str, Vec<&SelectionSet>> = HashMap::new();
    for field in introspection {
        let key = field.response_key().node.as_str();
        if *key_of.entry(field.name.node.as_str()).or_insert(key) != key {
            return true;
        }
        trees.entry(key).or_default().push(&field.selection_set.node);
    }
    trees.into_values().any(|sets| repeated(document, sets))
}

// `true` khi query có field gốc `__schema` hay `__type` (mở fragment): dựng câu trả lời tốn CPU theo cỡ schema.
pub(crate) fn asks_schema(document: &ExecutableDocument) -> bool {
    let mut roots = Vec::new();
    for (_, operation) in document.operations.iter() {
        collect(document, &operation.node.selection_set.node, &mut roots, &mut Vec::new());
    }
    roots.iter().any(|field| matches!(field.name.node.as_str(), "__schema" | "__type"))
}

// Độ sâu tối đa trong cây introspection: query chuẩn của graphql-js (GraphiQL, Apollo, codegen) lồng `ofType` 7–9
// tầng dưới `__schema > types > fields > args > type`, sâu tới 15 field — hơn độ sâu mặc định của field dữ liệu (10).
// Cỡ kết quả vẫn bị ngân sách đầu ra chặn (`IntrospectionBudget`).
pub(crate) const INTROSPECTION_DEPTH: usize = 16;

// `true` khi query lồng field sâu quá: cây của field dữ liệu quá `max_depth`, cây introspection quá
// `max(max_depth, INTROSPECTION_DEPTH)` (thay trần độ sâu của thư viện, vốn chỉ có một trần cho cả hai). Đếm như thư
// viện: mỗi field (kể cả `__typename`) một tầng, fragment mở ra tại chỗ; độ sâu của mỗi fragment nhớ lại (không mở lại
// lũy thừa), spread vòng thì bỏ qua (thư viện từ chối sau).
pub(crate) fn too_deep(document: &ExecutableDocument, max_depth: usize) -> bool {
    let mut memo = HashMap::new();
    let mut roots = Vec::new();
    for (_, operation) in document.operations.iter() {
        collect(document, &operation.node.selection_set.node, &mut roots, &mut Vec::new());
    }
    roots.into_iter().any(|field| {
        let cap = if matches!(field.name.node.as_str(), "__schema" | "__type") {
            max_depth.max(INTROSPECTION_DEPTH)
        } else {
            max_depth
        };
        1 + depth(document, &field.selection_set.node, &mut memo, &mut Vec::new()) > cap
    })
}

// Số tầng field sâu nhất bên dưới `set`.
fn depth<'a>(
    document: &'a ExecutableDocument,
    set: &'a SelectionSet,
    memo: &mut HashMap<&'a str, usize>,
    open: &mut Vec<&'a str>,
) -> usize {
    let mut deepest = 0;
    for selection in &set.items {
        let below = match &selection.node {
            Selection::Field(field) => {
                1 + depth(document, &field.node.selection_set.node, memo, open)
            }
            Selection::InlineFragment(fragment) => {
                depth(document, &fragment.node.selection_set.node, memo, open)
            }
            Selection::FragmentSpread(spread) => {
                let name = spread.node.fragment_name.node.as_str();
                if let Some(known) = memo.get(name) {
                    *known
                } else if open.contains(&name) {
                    0
                } else if let Some(fragment) = document.fragments.get(name) {
                    open.push(name);
                    let found = depth(document, &fragment.node.selection_set.node, memo, open);
                    open.pop();
                    memo.insert(name, found);
                    found
                } else {
                    0
                }
            }
        };
        deepest = deepest.max(below);
    }
    deepest
}

// Các selection set cùng một vị trí trong kết quả (thư viện gộp field cùng tên trả về): field nào mang hai tên trả về
// là một bản sao thêm. Vòng theo độ lồng của query (đã chặn trước ở `nesting_cap`), mỗi lớp duyệt phần đã mở rộng của
// nó (đã chặn bởi `expanded_size`).
fn repeated<'a>(document: &'a ExecutableDocument, sets: Vec<&'a SelectionSet>) -> bool {
    let mut fields = Vec::new();
    for set in sets {
        collect(document, set, &mut fields, &mut Vec::new());
    }
    let mut key_of: HashMap<&str, &str> = HashMap::new();
    let mut children: HashMap<&str, Vec<&SelectionSet>> = HashMap::new();
    for field in fields {
        let name = field.name.node.as_str();
        let key = field.response_key().node.as_str();
        if *key_of.entry(name).or_insert(key) != key {
            return true;
        }
        children.entry(key).or_default().push(&field.selection_set.node);
    }
    children.into_values().any(|sets| repeated(document, sets))
}

// Field của một selection set, mở inline fragment và fragment spread (spread vòng thì bỏ qua: thư viện từ chối sau).
fn collect<'a>(
    document: &'a ExecutableDocument,
    set: &'a SelectionSet,
    out: &mut Vec<&'a Field>,
    open: &mut Vec<&'a str>,
) {
    for selection in &set.items {
        match &selection.node {
            Selection::Field(field) => out.push(&field.node),
            Selection::InlineFragment(fragment) => {
                collect(document, &fragment.node.selection_set.node, out, open);
            }
            Selection::FragmentSpread(spread) => {
                let name = spread.node.fragment_name.node.as_str();
                if open.contains(&name) {
                    continue;
                }
                if let Some(fragment) = document.fragments.get(name) {
                    open.push(name);
                    collect(document, &fragment.node.selection_set.node, out, open);
                    open.pop();
                }
            }
        }
    }
}

// Tính phí từng giá trị introspection vào ngân sách đầu ra của request. Thư viện gọi `resolve` cho mỗi field và mỗi
// phần tử danh sách của introspection (`is_for_introspection`), từ lá lên; mỗi lần chỉ tính lớp ngoài của giá trị (lá:
// cả chuỗi; danh sách: vỏ; object: các mục) vì lớp trong đã tính ở lần gọi của chính nó. `__typename` không qua
// `resolve` (thư viện tự điền), nên tính cùng object chứa nó. Ngân sách hết thì field sau trả `null` mà không chạy;
// lỗi chỉ báo một lần.
pub(crate) struct IntrospectionBudget;

impl ExtensionFactory for IntrospectionBudget {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(IntrospectionBudget)
    }
}

// `async_trait`: trait `Extension` của async-graphql khai bằng macro này (hàm async trong trait dùng qua `dyn`).
#[async_trait::async_trait]
impl Extension for IntrospectionBudget {
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        let caller = ctx.data_opt::<Arc<Caller>>().filter(|_| info.is_for_introspection);
        let Some(caller) = caller else {
            return next.run(ctx, info).await;
        };
        // Danh sách của thư viện coi `None` là lỗi của chính nó: trả `Some(Null)`.
        if caller.spent() {
            return Ok(Some(Value::Null));
        }
        let pos = info.field.name.pos;
        let value = next.run(ctx, info).await?;
        let bytes = value.as_ref().map_or(PER_VALUE, outer_bytes);
        match caller.charge(bytes) {
            Ok(()) => Ok(value),
            Err(true) => Err(overrun_error().into_server_error(pos)),
            Err(false) => Ok(Some(Value::Null)),
        }
    }
}

// Byte của lớp ngoài một giá trị introspection (cùng đơn vị với `shape::json_bytes`).
fn outer_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => escaped_len(text).saturating_add(PER_VALUE),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                let typename = match value {
                    // Giá trị của `__typename` là tên một kiểu introspection (`__Type`, `__Field`…).
                    Value::String(text) if text.starts_with("__") => {
                        escaped_len(text).saturating_add(PER_VALUE)
                    }
                    _ => 0,
                };
                escaped_len(key).saturating_add(PER_ENTRY).saturating_add(typename)
            })
            .fold(PER_VALUE, usize::saturating_add),
        _ => PER_VALUE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repeats(query: &str) -> bool {
        introspection_repeated(&async_graphql::parser::parse_query(query).unwrap())
    }

    #[test]
    fn chan_introspection_lap_qua_alias() {
        assert!(!repeats("{ __schema { types { name fields { name } } } }"));
        assert!(!repeats("{ __typename a: __typename __schema { queryType { name } } }"));
        assert!(!repeats("{ __schema { __typename types { __typename name } } }"));
        assert!(repeats("{ __schema { types { fields { a: __typename b: __typename } } } }"));
        assert!(repeats("{ __schema { types { __typename t: __typename } } }"));
        // Cùng tên trả về: thư viện gộp làm một, không phải bản sao.
        assert!(!repeats("{ __schema { types { name } types { description } } }"));
        assert!(!repeats("{ __schema { ...A ...A } } fragment A on __Schema { types { name } }"));
        assert!(repeats("{ __schema { a: types { name } b: types { name } } }"));
        assert!(repeats("{ __schema { types { name } b: types { name } } }"));
        assert!(repeats("{ a: __schema { types { name } } b: __schema { types { name } } }"));
        assert!(!repeats(
            "{ __schema { description } __type(name: \"Query\") { d: description } }"
        ));
        assert!(repeats("{ __type(name: \"Query\") { name } t: __type(name: \"Tag\") { name } }"));
        // Alias sâu bên trong, qua fragment và inline fragment, và qua hai field cha cùng tên được gộp.
        assert!(repeats("{ __schema { types { fields { a: args { name } b: args { name } } } } }"));
        assert!(repeats(
            "{ __schema { types { ...A ... on __Type { b: fields { name } } } } } \
             fragment A on __Type { a: fields { name } }"
        ));
        assert!(repeats(
            "{ __schema { types { a: fields { name } } types { b: fields { name } } } }"
        ));
        // Field dữ liệu thường được alias tuỳ ý (có trần byte riêng).
        assert!(!repeats("{ a: notes { id } b: notes { id } }"));
        // Fragment vòng không làm treo.
        assert!(!repeats("{ __schema { ...A } } fragment A on __Schema { ...A types { name } }"));
    }

    #[test]
    fn phi_lop_ngoai_cua_gia_tri_introspection() {
        let text = Value::String("ab\u{1}".into());
        assert_eq!(outer_bytes(&text), 2 + 6 + PER_VALUE);
        let mut map = async_graphql::indexmap::IndexMap::new();
        map.insert(async_graphql::Name::new("t"), Value::String("__Type".into()));
        map.insert(async_graphql::Name::new("name"), Value::String("Query".into()));
        // `__typename` tính cùng object; `name` đã tính ở lần gọi của chính nó.
        assert_eq!(
            outer_bytes(&Value::Object(map)),
            PER_VALUE + (1 + PER_ENTRY + 6 + PER_VALUE) + (4 + PER_ENTRY)
        );
        assert_eq!(outer_bytes(&Value::List(vec![text])), PER_VALUE);
    }

    #[test]
    fn do_sau_rieng_cho_introspection() {
        let deep = |query: &str, max: usize| {
            too_deep(&async_graphql::parser::parse_query(query).unwrap(), max)
        };
        assert!(!deep("{ a { b { c } } }", 3));
        assert!(deep("{ a { b { c { d } } } }", 3));
        assert!(deep("{ a { ...F } } fragment F on A { b { c { d } } }", 3));
        assert!(!deep("{ a { ...F ...F } } fragment F on A { b }", 3));
        // Introspection được tới `INTROSPECTION_DEPTH`.
        let of_type = "ofType { ".repeat(10) + "name" + &" }".repeat(10);
        assert!(!deep(
            &format!("{{ __schema {{ types {{ fields {{ type {{ {of_type} }} }} }} }} }}"),
            10
        ));
        assert!(deep(&format!("{{ notes {{ items {{ type {{ {of_type} }} }} }} }}"), 10));
        let deeper = "ofType { ".repeat(13) + "name" + &" }".repeat(13);
        assert!(deep(
            &format!("{{ __schema {{ types {{ fields {{ type {{ {deeper} }} }} }} }} }}"),
            10
        ));
        // Spread vòng không làm treo.
        assert!(!deep("{ a { ...F } } fragment F on A { b ...F }", 3));
    }
}
