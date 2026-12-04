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

// Document chỉ còn operation sẽ chạy và fragment nó với tới. `None` khi không chọn được operation (nhiều operation
// mà không nêu `operationName`, hay không có operation mang tên đó): endpoint từ chối trước khi kiểm.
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

// Số bước rule gộp field của thư viện sẽ làm (mỗi field gom được một bước, mỗi lần so field trùng tên `2 + số đối số`
// của field đầu — số lỗi tối đa nó có thể báo), trên mọi selection set của operation và của mọi fragment còn lại,
// cộng bão hoà tới `cap`.
pub(crate) fn merge_cost(document: &ExecutableDocument, cap: usize) -> usize {
    let mut total = 0usize;
    let roots = document
        .operations
        .iter()
        .map(|(_, operation)| &operation.node.selection_set.node)
        .chain(document.fragments.values().map(|fragment| &fragment.node.selection_set.node));
    let mut sizes = HashMap::new();
    for set in roots {
        total =
            total.saturating_add(nested_cost(document, &mut sizes, set, cap.saturating_sub(total)));
        if total > cap {
            return total;
        }
    }
    total
}

// Chi phí của `set` và của mọi selection set lồng trong nó (field con, inline fragment) — thư viện chạy rule ở từng set.
fn nested_cost(
    document: &ExecutableDocument,
    sizes: &mut HashMap<usize, usize>,
    set: &SelectionSet,
    cap: usize,
) -> usize {
    let mut conflicts =
        Conflicts { document, sizes, outputs: HashMap::new(), visited: HashSet::new() };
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
        total =
            total.saturating_add(nested_cost(document, sizes, inner, cap.saturating_sub(total)));
    }
    total
}

// Bản sao cách thư viện gom field của một set (`FindConflicts`): fragment nào cũng chỉ mở một lần mỗi set.
struct Conflicts<'a, 'm> {
    document: &'a ExecutableDocument,
    // Cỡ giá trị đối số của từng field (theo địa chỉ field), tính một lần cho cả lượt đếm.
    sizes: &'m mut HashMap<usize, usize>,
    // Field đầu của mỗi tên trả về: (số đối số, độ lớn dạng chữ của các giá trị đối số).
    outputs: HashMap<(Option<&'a str>, &'a str), (usize, usize)>,
    visited: HashSet<&'a str>,
}

impl<'a> Conflicts<'a, '_> {
    fn find(&mut self, on_type: Option<&'a str>, set: &'a SelectionSet, cap: usize) -> usize {
        let mut total = 0usize;
        for selection in &set.items {
            if total > cap {
                return total;
            }
            let part = match &selection.node {
                Selection::Field(field) => {
                    let name = field.node.alias.as_ref().unwrap_or(&field.node.name).node.as_str();
                    // Mỗi lần so với field đầu: hai lỗi có thể có, tìm từng đối số của field đầu trong field này
                    // (tìm tuyến tính) và so giá trị (cỡ dạng chữ của giá trị — đếm thừa vô hại).
                    let arguments = field.node.arguments.len();
                    match self.outputs.get(&(on_type, name)) {
                        Some((first_arguments, first_size)) => 2usize
                            .saturating_add(first_arguments.saturating_mul(arguments.max(1)))
                            .saturating_add(*first_size),
                        // Lần đầu field vào set: tính cả cỡ giá trị, để K set chứa cùng field (qua fragment) bị trần
                        // chặn theo K × cỡ.
                        None => {
                            let key = std::ptr::from_ref(&field.node) as usize;
                            let size = *self
                                .sizes
                                .entry(key)
                                .or_insert_with(|| argument_weight(&field.node.arguments));
                            self.outputs.insert((on_type, name), (arguments, size));
                            1usize.saturating_add(size)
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
                    // Mở một spread cũng là một bước, kể cả khi fragment đã mở trong set này.
                    match self.document.fragments.get(name) {
                        Some(fragment) if self.visited.insert(name) => {
                            let on_type = Some(fragment.node.type_condition.node.on.node.as_str());
                            1usize.saturating_add(self.find(
                                on_type,
                                &fragment.node.selection_set.node,
                                cap.saturating_sub(total),
                            ))
                        }
                        _ => 1,
                    }
                }
            };
            total = total.saturating_add(part);
        }
        total
    }
}

// Trọng số của danh sách đối số: mỗi đối số một, cộng số nút của giá trị (phần tử list, trường object — đếm dấu phân
// cách và ngoặc trong dạng chữ GraphQL; đếm thừa vô hại). Dạng chữ dựng một lần cho mỗi field được hỏi.
pub(crate) fn argument_weight<V: std::fmt::Display>(
    arguments: &[(Positioned<Name>, Positioned<V>)],
) -> usize {
    arguments
        .iter()
        .map(|(_, value)| {
            let nodes = value
                .node
                .to_string()
                .bytes()
                .filter(|byte| matches!(byte, b',' | b'[' | b'{' | b':' | b'$'))
                .count();
            1usize.saturating_add(nodes)
        })
        .fold(0, usize::saturating_add)
}

// Số tham chiếu biến (`$x`) trong một giá trị đối số, kể cả trong list và object (mỗi tham chiếu có thể là một lỗi
// "biến chưa khai báo" hay "sai vị trí"). Đếm dấu `$` trong dạng chữ GraphQL của giá trị: kiểu giá trị chưa hằng của
// parser không được thư viện xuất ra để khớp mẫu; `$` trong chuỗi cũng tính (đếm thừa vô hại).
pub(crate) fn variables_in(value: &impl std::fmt::Display) -> usize {
    value.to_string().bytes().filter(|byte| *byte == b'$').count()
}

// Độ sâu dài nhất của chuỗi fragment spread (A dùng B, B dùng C…) từ operation, tính bằng vòng lặp (không đệ quy): các
// hàm đếm khác đệ quy theo chuỗi spread, một chuỗi vài chục nghìn mắt làm tràn stack, cả tiến trình chết. Thư viện tự
// từ chối độ sâu > 32, nhưng chỉ sau các bước đếm đó. Vòng lặp (fragment tự gọi lại) không làm dài thêm.
pub(crate) fn spread_depth(document: &ExecutableDocument) -> usize {
    let children = |name: &str| -> Vec<&str> {
        let mut found = Vec::new();
        if let Some(fragment) = document.fragments.get(name) {
            spreads(&fragment.node.selection_set.node, &mut |child| found.push(child));
        }
        found
    };
    let mut depth: HashMap<&str, usize> = HashMap::new();
    let mut deepest = 0usize;
    let mut roots = Vec::new();
    for (_, operation) in document.operations.iter() {
        spreads(&operation.node.selection_set.node, &mut |name| roots.push(name));
    }
    for root in roots {
        // Duyệt sau-thứ-tự bằng ngăn xếp: (fragment, đã mở con chưa).
        let mut stack: Vec<(&str, bool)> = vec![(root, false)];
        let mut open: HashSet<&str> = HashSet::new();
        while let Some((name, expanded)) = stack.pop() {
            if depth.contains_key(name) || !document.fragments.contains_key(name) {
                continue;
            }
            if expanded {
                open.remove(name);
                let below = children(name)
                    .into_iter()
                    .filter_map(|child| depth.get(child).copied())
                    .max()
                    .unwrap_or(0);
                depth.insert(name, below + 1);
                deepest = deepest.max(below + 1);
            } else if open.insert(name) {
                stack.push((name, true));
                for child in children(name) {
                    if !open.contains(child) {
                        stack.push((child, false));
                    }
                }
            }
        }
    }
    deepest
}

// Số bản sao giá trị biến thư viện sẽ dựng: rule kiểm kiểu đối số chép toàn bộ giá trị của biến (từ `variables` của
// request) MỖI lần biến đó được dùng, nên `[$v $v …]` với `$v` là list lớn thành hàng nghìn bản sao trong bộ nhớ (kiểm
// độc lập). Lần dùng đầu của mỗi biến miễn phí (một bản sao, cỡ đã bị giới hạn bởi thân request); mỗi lần sau tính số nút
// JSON của giá trị. Cộng bão hoà tới `cap`.
pub(crate) fn variable_copies(
    document: &ExecutableDocument,
    variables: &serde_json::Map<String, serde_json::Value>,
    cap: usize,
) -> usize {
    let mut seen: HashSet<String> = HashSet::new();
    let mut total = 0usize;
    // Trả số nút phải tính cho các biến trong `text` (dạng chữ của một giá trị đối số).
    let mut charge = |text: String| -> usize {
        let mut added = 0usize;
        let bytes = text.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'$' {
                let start = index + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                let name = &text[start..end];
                if !seen.insert(name.to_owned()) {
                    added = added.saturating_add(variables.get(name).map_or(1, json_nodes));
                }
                index = end;
            } else {
                index += 1;
            }
        }
        added
    };
    let mut sets: Vec<&SelectionSet> = Vec::new();
    for (_, operation) in document.operations.iter() {
        for directive in &operation.node.directives {
            directive.node.arguments.iter().for_each(|(_, value)| {
                total = total.saturating_add(charge(value.node.to_string()))
            });
        }
        sets.push(&operation.node.selection_set.node);
    }
    for fragment in document.fragments.values() {
        for directive in &fragment.node.directives {
            directive.node.arguments.iter().for_each(|(_, value)| {
                total = total.saturating_add(charge(value.node.to_string()))
            });
        }
        sets.push(&fragment.node.selection_set.node);
    }
    while let Some(set) = sets.pop() {
        for selection in &set.items {
            let (arguments, directives) = match &selection.node {
                Selection::Field(field) => {
                    sets.push(&field.node.selection_set.node);
                    (Some(&field.node.arguments), &field.node.directives)
                }
                Selection::InlineFragment(fragment) => {
                    sets.push(&fragment.node.selection_set.node);
                    (None, &fragment.node.directives)
                }
                Selection::FragmentSpread(spread) => (None, &spread.node.directives),
            };
            for (_, value) in arguments.into_iter().flatten() {
                total = total.saturating_add(charge(value.node.to_string()));
            }
            for directive in directives {
                directive.node.arguments.iter().for_each(|(_, value)| {
                    total = total.saturating_add(charge(value.node.to_string()))
                });
            }
        }
        if total > cap {
            break;
        }
    }
    total
}

// Số nút của một giá trị JSON (mỗi phần tử, mỗi trường, mỗi giá trị lá một nút).
fn json_nodes(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Array(items) => {
            items.iter().map(json_nodes).fold(1, usize::saturating_add)
        }
        serde_json::Value::Object(fields) => {
            fields.values().map(json_nodes).fold(1, usize::saturating_add)
        }
        _ => 1,
    }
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
        // Lần đầu: 1 + cỡ đối số (1); lần trùng: 2 + 1 × 1 + cỡ (1).
        assert_eq!(merge_cost(&parse("{ a(x: 1) a(x: 1) }"), 1000), 2 + 4);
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
    fn do_sau_chuoi_spread_bang_vong_lap() {
        let mut chain = String::from("{ ...F0 }");
        for index in 0..50_000 {
            chain.push_str(&format!(" fragment F{index} on Query {{ ...F{} }}", index + 1));
        }
        chain.push_str(" fragment F50000 on Query { a }");
        assert_eq!(spread_depth(&parse(&chain)), 50_001);
        assert_eq!(
            spread_depth(&parse(
                "{ ...A ...B } fragment A on Query { ...B } fragment B on Query { a }"
            )),
            2
        );
        assert_eq!(spread_depth(&parse("{ ...F } fragment F on Query { ...F a }")), 1);
    }

    #[test]
    fn ban_sao_bien_dung_lai() {
        let mut variables = serde_json::Map::new();
        variables.insert("v".to_owned(), serde_json::json!([1, 2, 3, 4]));
        let once = parse("{ a(x: $v) }");
        assert_eq!(variable_copies(&once, &variables, 1000), 0);
        let repeated = parse("{ a(x: [$v, $v, $v]) b @skip(if: $w) c @skip(if: $w) }");
        // Hai lần dùng lại `$v` (5 nút mỗi lần) + một lần dùng lại `$w` không có giá trị (1).
        assert_eq!(variable_copies(&repeated, &variables, 1000), 11);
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
