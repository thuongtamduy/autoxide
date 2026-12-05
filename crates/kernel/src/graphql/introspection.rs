// Introspection (`__schema`, `__type`) do thư viện tự trả lời từ schema, không gọi REST, nên không đi qua trần byte
// đầu ra của các field dữ liệu (`execute.rs`). Một field danh sách của introspection (`types`, `fields`…) trả cả
// schema (hàng nghìn kiểu, hàng nghìn field); viết nó dưới nhiều alias thì mỗi alias một bản sao, và vài trăm bản sao
// của một query vài KB đã là hàng trăm MB. Trước khi chạy: một field introspection gốc mỗi request, và trong cây của nó
// mỗi field chỉ dưới một tên trả về (không alias trùng) — không alias thì cỡ kết quả chỉ còn theo schema và độ sâu.

use std::collections::{HashMap, HashSet};

use async_graphql::parser::types::{ExecutableDocument, Field, Selection, SelectionSet};

// `true` khi query hỏi introspection nhiều lần: hơn một field `__schema` / `__type` ở gốc (theo tên trả về), hay một
// field trong cây introspection được viết dưới hai tên trả về khác nhau (sau khi mở fragment). `__typename` không tính
// (một chuỗi ngắn). Document đã gọn còn một operation (`prune`).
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
        if name == "__typename" {
            continue;
        }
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
}
