// Giới hạn mà `async-graphql` không tự có (số field gốc), và gắn `extensions.code` ổn định cho lỗi của chính
// GraphQL (cú pháp, kiểm hợp lệ, quá sâu, quá phức tạp) để client xử lý theo mã như lỗi REST.

use std::collections::HashSet;

use async_graphql::parser::types::{ExecutableDocument, Selection, SelectionSet};
use async_graphql::{ErrorExtensionValues, ServerError};

// Số field gốc của operation sẽ chạy (fragment ở tầng gốc được mở ra; alias tính riêng từng cái). `None` khi
// không xác định được operation (để bước thực thi báo lỗi chuẩn).
pub(crate) fn root_fields(
    document: &ExecutableDocument,
    operation_name: Option<&str>,
) -> Option<usize> {
    let operation = match operation_name {
        Some(name) => document
            .operations
            .iter()
            .find(|(found, _)| found.is_some_and(|found| found.as_str() == name)),
        None => {
            let mut all = document.operations.iter();
            let first = all.next();
            if all.next().is_some() { None } else { first }
        }
    }?;
    let mut visited = HashSet::new();
    Some(count(document, &operation.1.node.selection_set.node, &mut visited))
}

fn count<'a>(
    document: &'a ExecutableDocument,
    set: &'a SelectionSet,
    visited: &mut HashSet<&'a str>,
) -> usize {
    set.items
        .iter()
        .map(|selection| match &selection.node {
            Selection::Field(_) => 1,
            Selection::InlineFragment(fragment) => {
                count(document, &fragment.node.selection_set.node, visited)
            }
            Selection::FragmentSpread(spread) => {
                let name = spread.node.fragment_name.node.as_str();
                // Fragment tự gọi lại chính nó là lỗi kiểm hợp lệ; ở đây chỉ cần không lặp mãi.
                if !visited.insert(name) {
                    return 0;
                }
                document.fragments.get(name).map_or(0, |fragment| {
                    count(document, &fragment.node.selection_set.node, visited)
                })
            }
        })
        .sum()
}

// Lỗi của chính GraphQL (không phải lỗi REST của một field) nhận `extensions.code`; lỗi đã có mã giữ nguyên.
pub(crate) fn classify_errors(errors: &mut [ServerError]) {
    for error in errors {
        let has_code =
            error.extensions.as_ref().is_some_and(|extensions| extensions.get("code").is_some());
        if has_code {
            continue;
        }
        let code = if error.message.contains("nested too deep") {
            "graphql_too_deep"
        } else if error.message.contains("too complex") {
            "graphql_too_complex"
        } else if error.path.is_empty() {
            "graphql_invalid_query"
        } else {
            "internal_error"
        };
        let mut extensions = error.extensions.take().unwrap_or_else(ErrorExtensionValues::default);
        extensions.set("code", code);
        error.extensions = Some(extensions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(query: &str, name: Option<&str>) -> Option<usize> {
        let document = async_graphql::parser::parse_query(query).unwrap();
        root_fields(&document, name)
    }

    #[test]
    fn dem_field_goc_ke_ca_alias_va_fragment() {
        assert_eq!(fields("{ a b c: a }", None), Some(3));
        assert_eq!(fields("query { ...F x } fragment F on Query { a b }", None), Some(3));
        assert_eq!(fields("{ ... on Query { a b } }", None), Some(2));
        assert_eq!(fields("query A { a } query B { a b }", Some("B")), Some(2));
        assert_eq!(fields("query A { a } query B { a b }", None), None);
        assert_eq!(fields("query { ...F } fragment F on Query { ...F a }", None), Some(1));
    }
}
