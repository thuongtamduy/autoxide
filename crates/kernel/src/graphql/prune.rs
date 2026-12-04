// Gọn document trước bước kiểm hợp lệ của `async-graphql` (PT2-L2, kiểm độc lập lần 3). Thư viện không có trần số lỗi:
// mỗi lỗi kiểm hợp lệ được giữ trong bộ nhớ tới cuối, và nhiều rule chạy trên CẢ document (mọi operation, mọi fragment,
// kể cả fragment không dùng) hay theo từng cặp field. Hai việc ở đây chặn các đường khuếch đại đó:
//
// - `prune`: chỉ giữ operation sẽ chạy và các fragment nó với tới (bắc cầu). Operation khác không chạy, fragment không
//   dùng không ảnh hưởng kết quả — nhưng nếu để lại, rule theo từng operation × mọi fragment nhân số lỗi lên.
// - `merge_cost`: mô phỏng rule `OverlappingFieldsCanBeMerged` (mỗi selection set gom field qua fragment, so mọi field
//   cùng tên trả về với field đầu, mỗi đối số khác một lỗi): chi phí bình phương theo số field trùng tên.

use std::collections::{HashMap, HashSet};

use async_graphql::Name;
use async_graphql::Positioned;
use async_graphql::parser::types::{
    DocumentOperations, ExecutableDocument, FragmentDefinition, Selection, SelectionSet,
};

/// Document chỉ còn operation sẽ chạy và fragment nó với tới. `None` khi không chọn được operation (nhiều operation
/// mà không nêu `operationName`, hay không có operation mang tên đó): endpoint từ chối trước khi kiểm.
pub(crate) fn prune(
    document: &ExecutableDocument,
    operation_name: Option<&str>,
) -> Option<ExecutableDocument> {
    let operations = match (&document.operations, operation_name) {
        (DocumentOperations::Single(operation), None) => {
            DocumentOperations::Single(operation.clone())
        }
        (DocumentOperations::Multiple(all), Some(name)) => {
            let (found, operation) = all.get_key_value(name)?;
            DocumentOperations::Multiple(HashMap::from([(found.clone(), operation.clone())]))
        }
        (DocumentOperations::Multiple(all), None) if all.len() == 1 => {
            DocumentOperations::Multiple(all.clone())
        }
        _ => return None,
    };
    let mut kept: HashMap<Name, Positioned<FragmentDefinition>> = HashMap::new();
    let mut waiting: Vec<&SelectionSet> =
        operations.iter().map(|(_, operation)| &operation.node.selection_set.node).collect();
    // Duyệt theo danh sách chờ (không đệ quy theo chuỗi spread): mỗi fragment vào danh sách đúng một lần.
    while let Some(set) = waiting.pop() {
        spreads(set, &mut |name| {
            if let Some((key, fragment)) = document.fragments.get_key_value(name)
                && !kept.contains_key(key)
            {
                kept.insert(key.clone(), fragment.clone());
                waiting.push(&fragment.node.selection_set.node);
            }
        });
    }
    Some(ExecutableDocument { operations, fragments: kept })
}

// Gọi `found` với tên của mọi fragment spread trong `set` (cả trong field con và inline fragment).
fn spreads<'a>(set: &'a SelectionSet, found: &mut impl FnMut(&'a str)) {
    for selection in &set.items {
        match &selection.node {
            Selection::Field(field) => spreads(&field.node.selection_set.node, found),
            Selection::InlineFragment(fragment) => {
                spreads(&fragment.node.selection_set.node, found);
            }
            Selection::FragmentSpread(spread) => found(spread.node.fragment_name.node.as_str()),
        }
    }
}

/// Số bước rule gộp field của thư viện sẽ làm (mỗi field gom được một bước, mỗi lần so field trùng tên `2 + số đối số`
/// của field đầu — số lỗi tối đa nó có thể báo), trên mọi selection set của operation và của mọi fragment còn lại,
/// cộng bão hoà tới `cap`.
pub(crate) fn merge_cost(document: &ExecutableDocument, cap: usize) -> usize {
    let mut total = 0usize;
    let roots = document
        .operations
        .iter()
        .map(|(_, operation)| &operation.node.selection_set.node)
        .chain(document.fragments.values().map(|fragment| &fragment.node.selection_set.node));
    for set in roots {
        total = total.saturating_add(nested_cost(document, set, cap.saturating_sub(total)));
        if total > cap {
            return total;
        }
    }
    total
}

// Chi phí của `set` và của mọi selection set lồng trong nó (field con, inline fragment) — thư viện chạy rule ở từng set.
fn nested_cost(document: &ExecutableDocument, set: &SelectionSet, cap: usize) -> usize {
    let mut conflicts = Conflicts { document, outputs: HashMap::new(), visited: HashSet::new() };
    let mut total = conflicts.find(None, set, cap);
    for selection in &set.items {
        if total > cap {
            return total;
        }
        let inner = match &selection.node {
            Selection::Field(field) => &field.node.selection_set.node,
            Selection::InlineFragment(fragment) => &fragment.node.selection_set.node,
            Selection::FragmentSpread(_) => continue,
        };
        total = total.saturating_add(nested_cost(document, inner, cap.saturating_sub(total)));
    }
    total
}

// Bản sao cách thư viện gom field của một set (`FindConflicts`): fragment nào cũng chỉ mở một lần mỗi set.
struct Conflicts<'a> {
    document: &'a ExecutableDocument,
    outputs: HashMap<(Option<&'a str>, &'a str), usize>,
    visited: HashSet<&'a str>,
}

impl<'a> Conflicts<'a> {
    fn find(&mut self, on_type: Option<&'a str>, set: &'a SelectionSet, cap: usize) -> usize {
        let mut total = 0usize;
        for selection in &set.items {
            if total > cap {
                return total;
            }
            let part = match &selection.node {
                Selection::Field(field) => {
                    let name = field.node.alias.as_ref().unwrap_or(&field.node.name).node.as_str();
                    match self.outputs.get(&(on_type, name)) {
                        Some(first_arguments) => 3usize.saturating_add(*first_arguments),
                        None => {
                            self.outputs.insert((on_type, name), field.node.arguments.len());
                            1
                        }
                    }
                }
                Selection::InlineFragment(fragment) => {
                    let on_type = fragment
                        .node
                        .type_condition
                        .as_ref()
                        .map(|condition| condition.node.on.node.as_str());
                    self.find(on_type, &fragment.node.selection_set.node, cap.saturating_sub(total))
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    match self.document.fragments.get(name) {
                        Some(fragment) if self.visited.insert(name) => {
                            let on_type = Some(fragment.node.type_condition.node.on.node.as_str());
                            self.find(
                                on_type,
                                &fragment.node.selection_set.node,
                                cap.saturating_sub(total),
                            )
                        }
                        _ => 0,
                    }
                }
            };
            total = total.saturating_add(part);
        }
        total
    }
}

/// Số tham chiếu biến (`$x`) trong một giá trị đối số, kể cả trong list và object (mỗi tham chiếu có thể là một lỗi
/// "biến chưa khai báo" hay "sai vị trí"). Đếm dấu `$` trong dạng chữ GraphQL của giá trị: kiểu giá trị chưa hằng của
/// parser không được thư viện xuất ra để khớp mẫu; `$` trong chuỗi cũng tính (đếm thừa vô hại).
pub(crate) fn variables_in(value: &impl std::fmt::Display) -> usize {
    value.to_string().bytes().filter(|byte| *byte == b'$').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(query: &str) -> ExecutableDocument {
        async_graphql::parser::parse_query(query).unwrap()
    }

    #[test]
    fn chi_giu_operation_chay_va_fragment_voi_toi() {
        let document = parse(
            "query A { ...F } query B { b } fragment F on Query { ...G } fragment G on Query { a } \
             fragment Unused on Query { z }",
        );
        let pruned = prune(&document, Some("A")).unwrap();
        assert_eq!(pruned.operations.iter().count(), 1);
        let mut kept: Vec<&str> = pruned.fragments.keys().map(Name::as_str).collect();
        kept.sort_unstable();
        assert_eq!(kept, ["F", "G"]);
        assert!(prune(&document, None).is_none(), "nhiều operation mà không nêu tên");
        assert!(prune(&document, Some("C")).is_none());
        let single = parse("{ a } fragment Unused on Query { z }");
        assert!(prune(&single, None).unwrap().fragments.is_empty());
        assert!(prune(&single, Some("A")).is_none());
        // Fragment tự gọi lại chính nó không làm vòng lặp mãi.
        let cycle = parse("{ ...F } fragment F on Query { ...F a }");
        assert_eq!(prune(&cycle, None).unwrap().fragments.len(), 1);
    }

    #[test]
    fn chi_phi_gop_field_trung_ten_tang_binh_phuong() {
        assert_eq!(merge_cost(&parse("{ a b { c } }"), 1000), 3);
        assert_eq!(merge_cost(&parse("{ a(x: 1) a(x: 1) }"), 1000), 1 + 4);
        let arguments = "first: 1 ".repeat(999);
        let fields = format!("z: a({arguments}) {}", "z: b ".repeat(998));
        let quadratic = parse(&format!("{{ obj {{ {fields} }} }}"));
        assert!(merge_cost(&quadratic, 2000) > 2000);
        // Fragment dùng ở nhiều nơi: mỗi set gom lại nó.
        let shared = format!(
            "{{ a ...G1 }} fragment F on Query {{ {} }} fragment G1 on Query {{ ...F }}",
            "z: a(first: 1) ".repeat(300)
        );
        assert!(merge_cost(&parse(&shared), 2000) > 2000);
    }

    #[test]
    fn dem_bien_trong_gia_tri() {
        let document = parse("{ a(x: [$a, {k: $b, l: [$c]}], y: 1) }");
        let (_, operation) = document.operations.iter().next().unwrap();
        let Selection::Field(field) = &operation.node.selection_set.node.items[0].node else {
            panic!("a field");
        };
        let count: usize =
            field.node.arguments.iter().map(|(_, value)| variables_in(&value.node)).sum();
        assert_eq!(count, 3);
    }
}
