// Introspection (`__schema`, `__type`) do thư viện tự trả lời từ schema, không gọi REST, nên không đi qua resolver
// của ta. Một field danh sách của introspection (`types`, `fields`…) trả cả schema (hàng nghìn kiểu, hàng nghìn
// field); viết nó — hay `__typename` bên trong nó — dưới nhiều alias thì mỗi alias một bản sao, và vài trăm bản sao
// đã là hàng trăm MB. Hai lớp:
// - trước khi chạy: một field introspection gốc mỗi request, và trong cây của nó mỗi field (kể cả `__typename`) chỉ
//   dưới một tên trả về;
// - trong khi chạy: extension `IntrospectionBudget` tính mỗi giá trị introspection dựng ra vào cùng ngân sách đầu ra
//   với field dữ liệu (`Caller::charge`), nên độ sâu hay schema lớn cũng không vượt được ngân sách.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
};
use async_graphql::parser::types::{ExecutableDocument, Field, Selection, SelectionSet};
use async_graphql::{ServerResult, Value};

use super::execute::{Caller, overrun_error};
use super::limits::escaped_len;
use super::shape::{PER_ENTRY, PER_VALUE};

// `true` khi query hỏi introspection nhiều lần: hơn một field `__schema` / `__type` ở gốc (theo tên trả về), hay một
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
    let keys: HashSet<&str> =
        introspection.iter().map(|field| field.response_key().node.as_str()).collect();
    if keys.len() > 1 {
        return true;
    }
    let sets = introspection.iter().map(|field| &field.selection_set.node).collect();
    repeated(document, sets)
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
        assert!(repeats("{ __schema { queryType { name } } __type(name: \"Query\") { name } }"));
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
}
