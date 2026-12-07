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
use async_graphql::Value as ConstValue;
use async_graphql::parser::types::{
    Directive, DocumentOperations, ExecutableDocument, FragmentDefinition, Selection, SelectionSet,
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

// Biến client không gửi (nullable, không có mặc định), đặt trong object đầu vào: theo đặc tả GraphQL (CoerceInputValues)
// field đó "vắng", không phải `null` — mà thư viện lại thay biến vắng bằng `null`, và REST phân biệt hai thứ (vắng: giữ
// nguyên, `null`: xoá giá trị). Kiểu giá trị có biến của thư viện không công khai, nên không viết lại document được:
// tính trước, cho mỗi field gốc (theo khoá trả lời), một "mặt nạ" của từng đối số — giá trị đã giải với biến vắng thay
// bằng dấu `ABSENT` — rồi lúc chạy bỏ các field mang dấu khỏi đối số đã giải ([`drop_absent`]). Phần tử của list giữ
// `null`, đúng đặc tả. Chạy sau `prune` (document chỉ còn operation sẽ chạy, nên tập biến là của nó).
pub(crate) type AbsentMasks = HashMap<String, Vec<(Name, ConstValue)>>;

/// The marker of a variable the client did not send, in a mask: binary data, which GraphQL text never yields.
fn absent_marker() -> ConstValue {
    ConstValue::Binary(bytes::Bytes::from_static(b"\0autoxide-absent-variable"))
}

pub(crate) fn absent_masks(
    document: &ExecutableDocument,
    provided: impl Fn(&Name) -> bool,
) -> AbsentMasks {
    let mut absent = HashSet::new();
    for (_, operation) in document.operations.iter() {
        for definition in &operation.node.variable_definitions {
            let definition = &definition.node;
            if definition.var_type.node.nullable
                && definition.default_value.is_none()
                && !provided(&definition.name.node)
            {
                absent.insert(definition.name.node.clone());
            }
        }
    }
    let mut masks = AbsentMasks::new();
    if absent.is_empty() {
        return masks;
    }
    let mut seen = HashSet::new();
    let mut waiting: Vec<&SelectionSet> = document
        .operations
        .iter()
        .map(|(_, operation)| &operation.node.selection_set.node)
        .collect();
    // Chỉ field gốc mới gọi REST với thân; fragment ở gốc mở một lần (danh sách chờ, không đệ quy theo chuỗi spread).
    while let Some(set) = waiting.pop() {
        for selection in &set.items {
            match &selection.node {
                Selection::Field(field) => {
                    let key = field.node.response_key().node.to_string();
                    for (name, value) in &field.node.arguments {
                        let mask = value
                            .node
                            .clone()
                            .into_const_with(|variable| {
                                Ok::<_, std::convert::Infallible>(if absent.contains(&variable) {
                                    absent_marker()
                                } else {
                                    ConstValue::Null
                                })
                            })
                            .unwrap_or(ConstValue::Null);
                        if marked(&mask) {
                            masks.entry(key.clone()).or_default().push((name.node.clone(), mask));
                        }
                    }
                }
                Selection::InlineFragment(fragment) => {
                    waiting.push(&fragment.node.selection_set.node)
                }
                Selection::FragmentSpread(spread) => {
                    let name = &spread.node.fragment_name.node;
                    if seen.insert(name.clone())
                        && let Some(fragment) = document.fragments.get(name)
                    {
                        waiting.push(&fragment.node.selection_set.node);
                    }
                }
            }
        }
    }
    masks
}

// Mặt nạ có dấu biến vắng ở đâu đó (độ sâu đã bị chặn trước khi parse bởi trần lồng ngoặc).
fn marked(mask: &ConstValue) -> bool {
    match mask {
        ConstValue::Binary(_) => *mask == absent_marker(),
        ConstValue::Object(fields) => fields.values().any(marked),
        ConstValue::List(items) => items.iter().any(marked),
        _ => false,
    }
}

/// Removes from `value` (an argument already resolved) every object field that `mask` marks as an absent variable.
pub(crate) fn drop_absent(value: &mut ConstValue, mask: &ConstValue) {
    match (value, mask) {
        (ConstValue::Object(fields), ConstValue::Object(masks)) => {
            for (name, inner) in masks {
                if *inner == absent_marker() {
                    fields.shift_remove(name);
                } else if let Some(field) = fields.get_mut(name) {
                    drop_absent(field, inner);
                }
            }
        }
        (ConstValue::List(items), ConstValue::List(masks)) => {
            for (item, inner) in items.iter_mut().zip(masks) {
                drop_absent(item, inner);
            }
        }
        _ => {}
    }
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
            let nodes = outside_strings(&value.node.to_string())
                .filter(|byte| matches!(byte, b',' | b'[' | b'{' | b':' | b'$'))
                .count();
            1usize.saturating_add(nodes)
        })
        .fold(0, usize::saturating_add)
}

// Số tham chiếu biến (`$x`) trong một giá trị đối số, kể cả trong list và object (mỗi tham chiếu có thể là một lỗi
// "biến chưa khai báo" hay "sai vị trí"). Đếm dấu `$` trong dạng chữ GraphQL của giá trị: kiểu giá trị chưa hằng của
// parser không được thư viện xuất ra để khớp mẫu; `$` trong chuỗi không tính.
pub(crate) fn variables_in(value: &impl std::fmt::Display) -> usize {
    outside_strings(&value.to_string()).filter(|byte| *byte == b'$').count()
}

// Các byte của dạng chữ GraphQL một giá trị, bỏ phần trong chuỗi: văn bản dài viết thẳng trong đối số (có dấu phẩy, `$`,
// ngoặc) không phải nút của giá trị, đếm vào thì một mutation hợp lệ bị từ chối nhầm. Dạng chữ do thư viện in ra: mọi
// chuỗi (kể cả chuỗi khối) in thành `"…"` với `"` và `\` thoát bằng `\`.
fn outside_strings(text: &str) -> impl Iterator<Item = u8> + '_ {
    let (mut inside, mut escaped) = (false, false);
    text.bytes().filter(move |byte| {
        if inside {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => inside = false,
                _ => {}
            }
            false
        } else if *byte == b'"' {
            inside = true;
            false
        } else {
            true
        }
    })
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

// Cỡ các bản sao giá trị biến thư viện sẽ dựng: rule kiểm kiểu đối số chép toàn bộ giá trị của biến (từ `variables` của
// request) MỖI lần biến đó xuất hiện trong cây đã mở (một fragment spread N lần là N lần), nên `[$v $v …]` hay một
// fragment chứa `$v` mở nhiều lần thành hàng nghìn bản sao trong bộ nhớ (kiểm độc lập). Mỗi lần dùng tính theo cỡ giá
// trị (`json_weight`: số nút + số byte chuỗi / 64), nên một chuỗi 1 MB nặng như 16 nghìn phần. Lần dùng đầu của mỗi biến
// miễn phí (một bản sao, cỡ đã bị giới hạn bởi thân request). Cộng bão hoà tới `cap`; trần `cap` phần ⇒ tổng các bản sao
// thêm không quá `cap` × 64 byte.
pub(crate) fn variable_copies(
    document: &ExecutableDocument,
    variables: &HashMap<String, usize>,
    cap: usize,
) -> usize {
    let mut walk = CopyWalk {
        document,
        variables,
        cap,
        defaults: default_weights(document),
        used: HashSet::new(),
        memo: HashMap::new(),
        busy: HashSet::new(),
    };
    let mut total = 0usize;
    for (_, operation) in document.operations.iter() {
        total = total
            .saturating_add(walk.directives(&operation.node.directives))
            .saturating_add(walk.set(&operation.node.selection_set.node));
        if total > cap.saturating_add(walk.free()) {
            return total.saturating_sub(walk.free());
        }
    }
    // Directive trên định nghĩa fragment: thư viện duyệt một lần, không theo từng lần mở.
    for fragment in document.fragments.values() {
        total = total.saturating_add(walk.directives(&fragment.node.directives));
    }
    total.saturating_sub(walk.free())
}

struct CopyWalk<'a> {
    document: &'a ExecutableDocument,
    variables: &'a HashMap<String, usize>,
    cap: usize,
    // Cỡ giá trị mặc định của biến (`$d: String = "…"`): biến không gửi trong `variables` thì lúc chạy thư viện chép giá
    // trị mặc định cho MỖI lần dùng, như giá trị gửi lên.
    defaults: HashMap<String, usize>,
    // Biến đã gặp: lần dùng đầu của mỗi biến được trừ ra ở cuối (`free`).
    used: HashSet<String>,
    // Cỡ đã mở của mỗi fragment (không phụ thuộc chỗ spread nên nhớ được).
    memo: HashMap<&'a str, usize>,
    busy: HashSet<&'a str>,
}

impl<'a> CopyWalk<'a> {
    fn weight_of(&self, name: &str) -> usize {
        match self.variables.get(name) {
            Some(weight) => *weight,
            None => self.defaults.get(name).copied().unwrap_or(1),
        }
    }

    fn free(&self) -> usize {
        self.used.iter().map(|name| self.weight_of(name)).fold(0, usize::saturating_add)
    }

    // Tổng cỡ các biến trong `text` (dạng chữ của một giá trị đối số), mỗi lần xuất hiện một lần. Bỏ phần trong chuỗi
    // như `variables_in`: `$5` trong một văn bản viết thẳng không phải biến.
    fn charge(&mut self, text: &str) -> usize {
        let mut added = 0usize;
        let outside: Vec<u8> = outside_strings(text).collect();
        let bytes = outside.as_slice();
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
                // Tên biến chỉ gồm chữ ASCII, số, `_`: luôn là UTF-8 hợp lệ.
                let name = std::str::from_utf8(&bytes[start..end]).unwrap_or_default();
                added = added.saturating_add(self.weight_of(name));
                if !self.used.contains(name) {
                    self.used.insert(name.to_owned());
                }
                index = end;
            } else {
                index += 1;
            }
        }
        added
    }

    fn arguments<V: std::fmt::Display>(
        &mut self,
        list: &[(Positioned<Name>, Positioned<V>)],
    ) -> usize {
        list.iter()
            .map(|(_, value)| self.charge(&value.node.to_string()))
            .fold(0, usize::saturating_add)
    }

    fn directives(&mut self, list: &[Positioned<Directive>]) -> usize {
        list.iter()
            .map(|directive| self.arguments(&directive.node.arguments))
            .fold(0, usize::saturating_add)
    }

    fn set(&mut self, set: &'a SelectionSet) -> usize {
        let mut total = 0usize;
        for selection in &set.items {
            let part = match &selection.node {
                Selection::Field(field) => self
                    .arguments(&field.node.arguments)
                    .saturating_add(self.directives(&field.node.directives))
                    .saturating_add(self.set(&field.node.selection_set.node)),
                Selection::InlineFragment(fragment) => self
                    .directives(&fragment.node.directives)
                    .saturating_add(self.set(&fragment.node.selection_set.node)),
                Selection::FragmentSpread(spread) => {
                    let directives = self.directives(&spread.node.directives);
                    let name = spread.node.fragment_name.node.as_str();
                    let body = match self.memo.get(name) {
                        Some(known) => *known,
                        // Fragment đang mở (vòng lặp — lỗi kiểm hợp lệ sẽ báo): không đếm thêm.
                        None if !self.busy.insert(name) => 0,
                        None => {
                            let document = self.document;
                            let found = document
                                .fragments
                                .get(name)
                                .map_or(0, |fragment| self.set(&fragment.node.selection_set.node));
                            self.busy.remove(name);
                            self.memo.insert(name, found);
                            found
                        }
                    };
                    directives.saturating_add(body)
                }
            };
            total = total.saturating_add(part);
            // Trần thô (chưa trừ phần miễn phí) để dừng sớm với fragment bomb; phần miễn phí không vượt cỡ thân request.
            if total > self.cap.saturating_mul(64).max(1 << 20) {
                return total;
            }
        }
        total
    }
}

// Cỡ giá trị mặc định của mỗi biến khai trong các operation (sau `prune` chỉ còn một), cùng thang với `json_weight`:
// một nút mỗi `[`, `{`, `,` của dạng chữ (mỗi phần tử list / object một nút; đếm cả ký tự trong chuỗi — thừa vô hại),
// cộng một mỗi 64 byte, cộng một.
fn default_weights(document: &ExecutableDocument) -> HashMap<String, usize> {
    let mut found = HashMap::new();
    for (_, operation) in document.operations.iter() {
        for variable in &operation.node.variable_definitions {
            if let Some(value) = &variable.node.default_value {
                let text = value.node.to_string();
                let nodes = text.bytes().filter(|byte| matches!(byte, b'[' | b'{' | b',')).count();
                let weight = 1usize.saturating_add(nodes).saturating_add(text.len() / 64);
                let slot = found.entry(variable.node.name.node.to_string()).or_insert(0usize);
                *slot = (*slot).max(weight);
            }
        }
    }
    found
}

// Cỡ giá trị của mỗi biến gửi lên (`json_weight`), tính trước khi giá trị chuyển vào request của thư viện — không
// phải giữ thêm một bản sao biến chỉ để đếm.
pub(crate) fn variable_weights(
    variables: &serde_json::Map<String, serde_json::Value>,
) -> HashMap<String, usize> {
    variables.iter().map(|(name, value)| (name.clone(), json_weight(value))).collect()
}

// Cỡ một giá trị JSON: mỗi phần tử, trường, giá trị lá một nút, cộng mỗi 64 byte chuỗi (cả tên trường) thêm một.
fn json_weight(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Array(items) => {
            items.iter().map(json_weight).fold(1, usize::saturating_add)
        }
        serde_json::Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| (key.len() / 64).saturating_add(json_weight(value)))
            .fold(1, usize::saturating_add),
        serde_json::Value::String(text) => 1 + text.len() / 64,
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
        assert_eq!(variable_copies(&once, &variable_weights(&variables), 1000), 0);
        let repeated = parse("{ a(x: [$v, $v, $v]) b @skip(if: $w) c @skip(if: $w) }");
        // Hai lần dùng lại `$v` (5 nút mỗi lần) + một lần dùng lại `$w` không có giá trị (1).
        assert_eq!(variable_copies(&repeated, &variable_weights(&variables), 1000), 11);
        // Chuỗi lớn tính theo byte; fragment mở nhiều lần tính mỗi lần.
        variables.insert("s".to_owned(), serde_json::json!("a".repeat(6400)));
        assert_eq!(variable_copies(&parse("{ a(x: $s) }"), &variable_weights(&variables), 1000), 0);
        assert_eq!(
            variable_copies(&parse("{ a(x: [$s, $s]) }"), &variable_weights(&variables), 1000),
            101
        );
        let spreads = parse("{ ...F ...F ...F } fragment F on Query { a(x: $s) }");
        assert_eq!(variable_copies(&spreads, &variable_weights(&variables), 1000), 202);
        // Biến không gửi lên mà có giá trị mặc định: tính theo cỡ giá trị mặc định.
        let big = "a".repeat(6400);
        let defaulted = parse(&format!("query($d: String = \"{big}\") {{ a(x: [$d, $d]) }}"));
        assert_eq!(variable_copies(&defaulted, &variable_weights(&variables), 1000), 101);
        // List rỗng lồng: mỗi phần tử một nút như `json_weight`.
        let lists = format!("query($d: [[Int]] = [{}]) {{ a(x: [$d, $d]) }}", "[] ".repeat(100));
        assert!(variable_copies(&parse(&lists), &variable_weights(&variables), 1000) >= 100);
        // `$v` trong một chuỗi viết thẳng (giá "$5", script) không phải biến: không tính.
        let text = parse(&format!("{{ a(x: \"{}\") b(x: $v) }}", "$v ".repeat(3000)));
        assert_eq!(variable_copies(&text, &variable_weights(&variables), 1000), 0);
    }

    // Biến vắng (nullable, không mặc định) trong object đầu vào bị bỏ khỏi object; biến có giá trị, có mặc định, hay
    // đứng ở phần tử list thì giữ. Field gốc trong fragment cũng có mặt nạ.
    #[test]
    fn bo_bien_vang_khoi_object_dau_vao() {
        let document = parse(
            "query($a: String, $b: String, $c: String = \"x\", $d: String!) { \
             f(input: {a: $a, b: $b, c: $c, d: $d, n: {a: $a, k: 1}, l: [$a, {a: $a}]}, top: $a) ...F } \
             fragment F on Query { g: h(input: {a: $a}) }",
        );
        let masks = absent_masks(&document, |name| name.as_str() == "b");
        let resolve = |text: &str| -> ConstValue {
            async_graphql::parser::parse_query(format!("{{ f(x: {text}) }}"))
                .ok()
                .and_then(|document| {
                    let (_, operation) = document.operations.iter().next()?;
                    let Selection::Field(field) = &operation.node.selection_set.node.items[0].node
                    else {
                        return None;
                    };
                    field.node.arguments[0].1.node.clone().into_const()
                })
                .unwrap()
        };
        let mut input = resolve(
            "{a: null, b: \"B\", c: \"x\", d: \"D\", n: {a: null, k: 1}, l: [null, {a: null}]}",
        );
        let (name, mask) =
            &masks["f"].iter().find(|(name, _)| name.as_str() == "input").cloned().unwrap();
        assert_eq!(name.as_str(), "input");
        drop_absent(&mut input, mask);
        assert_eq!(input.to_string(), "{b: \"B\", c: \"x\", d: \"D\", n: {k: 1}, l: [null, {}]}");
        assert!(masks["f"].iter().any(|(name, _)| name.as_str() == "top"));
        let mut inner = resolve("{a: null}");
        drop_absent(&mut inner, &masks["g"][0].1);
        assert_eq!(inner.to_string(), "{}");
        // Mọi biến đều gửi: không mặt nạ nào.
        assert!(absent_masks(&document, |_| true).is_empty());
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

    #[test]
    fn khong_dem_ky_tu_trong_chuoi() {
        let first_field = |query: &str| {
            let document = parse(query);
            let (_, operation) = document.operations.iter().next().unwrap();
            let Selection::Field(field) = &operation.node.selection_set.node.items[0].node else {
                panic!("a field");
            };
            field.node.clone()
        };
        // Văn bản dài viết thẳng: dấu phẩy, ngoặc, `$`, dấu nháy thoát bên trong không phải nút của giá trị.
        let text = "a, b: [c] {d} $e \\\" ".repeat(500);
        let field = first_field(&format!("{{ a(x: \"{text}\", y: \"\"\"{text}\"\"\") }}"));
        assert_eq!(argument_weight(&field.arguments), 2);
        let count: usize = field.arguments.iter().map(|(_, value)| variables_in(&value.node)).sum();
        assert_eq!(count, 0);
        // Ngoài chuỗi vẫn đếm.
        let field = first_field("{ a(x: [\"$,\", $v, {k: \"[\"}]) }");
        // `[`, `,`, `,`, `{`, `:` và `$` của `$v`.
        assert_eq!(argument_weight(&field.arguments), 1 + 6);
        let count: usize = field.arguments.iter().map(|(_, value)| variables_in(&value.node)).sum();
        assert_eq!(count, 1);
    }
}
