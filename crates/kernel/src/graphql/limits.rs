// Giới hạn mà `async-graphql` không tự có (số field gốc), và gắn `extensions.code` ổn định cho lỗi của chính
// GraphQL (cú pháp, kiểm hợp lệ, quá sâu, quá phức tạp) để client xử lý theo mã như lỗi REST.

use std::collections::{HashMap, HashSet};

use async_graphql::parser::types::{Directive, ExecutableDocument, Selection, SelectionSet};
use async_graphql::{ErrorExtensionValues, ServerError};
use async_graphql::{Name, Positioned};

use super::execute::LibraryError;
use crate::error::Error;
use crate::i18n::{Language, Translations};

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
    let mut memo = HashMap::new();
    let mut busy = HashSet::new();
    Some(count(document, &operation.1.node.selection_set.node, &mut memo, &mut busy))
}

// Mỗi LẦN xuất hiện của một spread tính lại (thư viện chạy mọi lần, không gộp): `F1 { ...F0 ...F0 }`, `F2 { ...F1
// ...F1 }`… nhân đôi mỗi tầng (kiểm độc lập). Nhớ kết quả theo fragment nên đếm tuyến tính; vòng lặp tính 0.
fn count<'a>(
    document: &'a ExecutableDocument,
    set: &'a SelectionSet,
    memo: &mut HashMap<&'a str, usize>,
    busy: &mut HashSet<&'a str>,
) -> usize {
    set.items
        .iter()
        .map(|selection| match &selection.node {
            Selection::Field(_) => 1,
            Selection::InlineFragment(fragment) => {
                count(document, &fragment.node.selection_set.node, memo, busy)
            }
            Selection::FragmentSpread(spread) => {
                let name = spread.node.fragment_name.node.as_str();
                if let Some(known) = memo.get(name) {
                    return *known;
                }
                // Fragment tự gọi lại chính nó là lỗi kiểm hợp lệ; ở đây chỉ cần không lặp mãi.
                if !busy.insert(name) {
                    return 0;
                }
                let found = document.fragments.get(name).map_or(0, |fragment| {
                    count(document, &fragment.node.selection_set.node, memo, busy)
                });
                busy.remove(name);
                memo.insert(name, found);
                found
            }
        })
        .fold(0, usize::saturating_add)
}

// Một lượt quét chữ của query TRƯỚC khi parse, bỏ qua chuỗi và comment `#` ĐÚNG như parser đọc chúng. Chỗ nào không
// chắc thì đếm THỪA (từ chối nhầm vô hại), không bao giờ đếm thiếu:
// - `"""` chỉ là chuỗi khối khi có `"""` đóng phía sau; không có thì dừng quét, `unclosed_block` (endpoint từ chối:
//   parser dò tới hết thân ở mỗi `"""` không đóng, query thật không bao giờ có);
// - chuỗi thường dừng ở `"` hay ở xuống dòng (chuỗi thường không được chứa xuống dòng; parser báo lỗi ở đó).
pub(crate) struct Scan {
    // Độ lồng lớn nhất của `{`, `[`, `(`: parser của `async-graphql` đệ quy theo độ lồng của giá trị (list / object
    // viết trong đối số) không giới hạn — vài nghìn tầng làm tràn stack, cả tiến trình chết (phát hiện khi kiểm độc lập).
    pub(crate) deepest: usize,
    // Tên dài nhất (chuỗi liền chữ / số / `_`: tên operation, fragment, biến, kiểu, field, alias, directive; số cũng
    // tính — đếm thừa vô hại): câu lỗi kiểm hợp lệ lặp lại tên (tên operation trong mỗi lỗi "biến không dùng"…), nên
    // một tên 30 KB nhân với hàng nghìn lỗi thành hàng trăm MB trước khi danh sách lỗi kịp bị cắt.
    pub(crate) longest_name: usize,
    // Số token (tên, số, chuỗi, dấu câu, comment, xuống dòng; không tính dấu cách, tab, dấu phẩy): parser tốn CPU và
    // bộ nhớ theo số token (mỗi `[]` một nút cây, mỗi `#` hay xuống dòng một cặp nút).
    pub(crate) tokens: usize,
    // Có `"""` không đóng (quét dừng ở đó; các số trên chỉ tính phần trước).
    pub(crate) unclosed_block: bool,
}

pub(crate) fn scan(query: &str) -> Scan {
    let bytes = query.as_bytes();
    let (mut depth, mut deepest, mut index) = (0usize, 0usize, 0usize);
    let (mut name, mut longest_name) = (0usize, 0usize);
    let mut tokens = 0usize;
    while index < bytes.len() {
        if bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_' {
            if name == 0 {
                tokens += 1;
            }
            name += 1;
            longest_name = longest_name.max(name);
            index += 1;
            continue;
        }
        name = 0;
        // Chuỗi, dấu câu, comment (cùng xuống dòng kết thúc nó), xuống dòng: mỗi cái một token (parser dựng nút cho mỗi
        // comment và mỗi xuống dòng); dấu cách, tab, dấu phẩy không tính. `...` tính ba, `\r\n` tính hai — thừa vô hại.
        if !matches!(bytes[index], b' ' | b'\t' | b',') {
            tokens += 1;
        }
        match bytes[index] {
            b'#' => {
                while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                    index += 1;
                }
            }
            b'"' if bytes[index..].starts_with(b"\"\"\"") => match block_end(bytes, index + 3) {
                // Trỏ vào dấu `"` cuối của `"""` đóng; vòng ngoài bước qua nó.
                Some(end) => index = end + 2,
                // Không đóng: dừng (quét tiếp thì mỗi `"""` sau lại dò tới hết thân — bậc hai).
                None => {
                    return Scan { deepest, longest_name, tokens, unclosed_block: true };
                }
            },
            b'"' => {
                index += 1;
                while index < bytes.len() && !matches!(bytes[index], b'"' | b'\n' | b'\r') {
                    index += if bytes[index] == b'\\' { 2 } else { 1 };
                }
                // Dừng ở xuống dòng: để vòng ngoài đọc tiếp từ đó (đếm thừa nếu sai, không thiếu).
                if index < bytes.len() && bytes[index] != b'"' {
                    continue;
                }
            }
            b'{' | b'[' | b'(' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' | b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        index += 1;
    }
    Scan { deepest, longest_name, tokens, unclosed_block: false }
}

// Vị trí bắt đầu của `"""` đóng chuỗi khối mở trước `from` (`\"""` là ba dấu nháy viết thoát), hay `None`.
fn block_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut index = from;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"\\\"\"\"") {
            index += 4;
        } else if bytes[index..].starts_with(b"\"\"\"") {
            return Some(index);
        } else {
            index += 1;
        }
    }
    None
}

// Số field sau khi mở mọi fragment (mỗi lần xuất hiện tính một), cộng bão hoà tới `cap`. Fragment được nhớ kích
// thước (memo) nên tốn thời gian tuyến tính theo độ dài query: "fragment bomb" (`F0 { ...F1 ...F1 }`,
// `F1 { ...F2 ...F2 }`…) nổ lũy thừa trong bước kiểm hợp lệ của `async-graphql`, nên phải chặn trước bước đó.
pub(crate) fn expanded_size(document: &ExecutableDocument, cap: usize) -> usize {
    let mut memo: HashMap<&str, usize> = HashMap::new();
    let mut busy: HashSet<&str> = HashSet::new();
    let mut total = 0usize;
    for (_, operation) in document.operations.iter() {
        total = total.saturating_add(size(
            document,
            &operation.node.selection_set.node,
            cap,
            &mut memo,
            &mut busy,
        ));
        if total > cap {
            return total;
        }
    }
    total
}

fn size<'a>(
    document: &'a ExecutableDocument,
    set: &'a SelectionSet,
    cap: usize,
    memo: &mut HashMap<&'a str, usize>,
    busy: &mut HashSet<&'a str>,
) -> usize {
    let mut total = 0usize;
    for selection in &set.items {
        let part = match &selection.node {
            // Thư viện duyệt đối số, directive và literal của field ở MỖI lần mở fragment (visitor độ phức tạp / độ
            // sâu chạy theo cây đã mở): trọng số field gồm cả chúng (kiểm độc lập).
            Selection::Field(field) => 1usize
                .saturating_add(super::prune::argument_weight(&field.node.arguments))
                .saturating_add(directive_weight(&field.node.directives))
                .saturating_add(size(document, &field.node.selection_set.node, cap, memo, busy)),
            Selection::InlineFragment(fragment) => 1usize
                .saturating_add(directive_weight(&fragment.node.directives))
                .saturating_add(size(document, &fragment.node.selection_set.node, cap, memo, busy)),
            // Mỗi lần mở một spread là một bước, kể cả fragment không có field nào: thư viện duyệt cây spread theo số
            // mũ, không nhớ kết quả (fragment bomb rỗng, kiểm độc lập).
            Selection::FragmentSpread(spread) => {
                1usize.saturating_add(directive_weight(&spread.node.directives)).saturating_add({
                    let name = spread.node.fragment_name.node.as_str();
                    match memo.get(name) {
                        Some(known) => *known,
                        // Fragment đang mở (vòng lặp — lỗi kiểm hợp lệ sẽ báo): không đếm thêm.
                        None if !busy.insert(name) => 0,
                        None => {
                            let found = document.fragments.get(name).map_or(0, |fragment| {
                                size(document, &fragment.node.selection_set.node, cap, memo, busy)
                            });
                            busy.remove(name);
                            memo.insert(name, found);
                            found
                        }
                    }
                })
            }
        };
        total = total.saturating_add(part);
        if total > cap {
            return total;
        }
    }
    total
}

// Mỗi directive một, cộng trọng số đối số của nó (thư viện cũng duyệt chúng ở mỗi lần mở fragment).
fn directive_weight(list: &[Positioned<Directive>]) -> usize {
    list.iter()
        .map(|directive| {
            1usize.saturating_add(super::prune::argument_weight(&directive.node.arguments))
        })
        .fold(0, usize::saturating_add)
}

// Số phần VIẾT RA trong query: field, fragment spread, inline fragment, biến, directive, đối số — trong mọi operation
// và mọi định nghĩa fragment (kể cả fragment không dùng; không mở fragment), cộng bão hoà tới `cap`. Bước kiểm hợp lệ
// của `async-graphql` báo một lỗi cho MỖI phần sai (field lạ, spread tới fragment không có, directive lạ…) và giữ hết
// trong bộ nhớ: một query 64 KiB cho ra hàng chục nghìn lỗi mà rate limit chỉ tính một request. Chặn trước
// bước đó; `expanded_size` thì đếm theo đường operation mở fragment ra (fragment bomb).
pub(crate) fn written_parts(document: &ExecutableDocument, cap: usize) -> usize {
    let mut total = 0usize;
    for (_, operation) in document.operations.iter() {
        let operation = &operation.node;
        total = total.saturating_add(directives(&operation.directives));
        for variable in &operation.variable_definitions {
            // Mỗi biến khai báo cũng là một lỗi tiềm năng ("biến không dùng").
            total = total.saturating_add(1).saturating_add(directives(&variable.node.directives));
        }
        total = total.saturating_add(parts(&operation.selection_set.node, cap));
        if total > cap {
            return total;
        }
    }
    for fragment in document.fragments.values() {
        total = total.saturating_add(directives(&fragment.node.directives));
        total = total.saturating_add(parts(&fragment.node.selection_set.node, cap));
        if total > cap {
            return total;
        }
    }
    total
}

fn directives(list: &[Positioned<Directive>]) -> usize {
    list.iter()
        .map(|directive| 1usize.saturating_add(arguments(&directive.node.arguments)))
        .fold(0, usize::saturating_add)
}

// Mỗi đối số tính một, cộng mọi tham chiếu biến trong giá trị của nó (list `[$a $b …]` là nhiều lỗi tiềm năng).
fn arguments<V: std::fmt::Display>(list: &[(Positioned<Name>, Positioned<V>)]) -> usize {
    list.iter()
        .map(|(_, value)| 1usize.saturating_add(super::prune::variables_in(&value.node)))
        .fold(0, usize::saturating_add)
}

fn parts(set: &SelectionSet, cap: usize) -> usize {
    let mut total = 0usize;
    for selection in &set.items {
        let part = match &selection.node {
            Selection::Field(field) => 1usize
                .saturating_add(arguments(&field.node.arguments))
                .saturating_add(directives(&field.node.directives))
                .saturating_add(parts(&field.node.selection_set.node, cap)),
            Selection::InlineFragment(fragment) => 1usize
                .saturating_add(directives(&fragment.node.directives))
                .saturating_add(parts(&fragment.node.selection_set.node, cap)),
            Selection::FragmentSpread(spread) => {
                1usize.saturating_add(directives(&spread.node.directives))
            }
        };
        total = total.saturating_add(part);
        if total > cap {
            return total;
        }
    }
    total
}

// Gọn danh sách lỗi trả về: bỏ lỗi trùng (cùng câu, cùng đường dẫn, cùng vị trí đầu) và giữ nhiều nhất `max`; trả số lỗi
// bị bỏ vì vượt trần (lỗi trùng không tính) để endpoint thêm một lỗi báo phần bị bỏ. Một query lỗi không bao giờ làm
// response lỗi lớn tuỳ ý.
pub(crate) fn trim_errors(errors: &mut Vec<ServerError>, max: usize) -> usize {
    use std::hash::{Hash, Hasher};
    // Khử trùng bằng hash (không chép từng câu lỗi vào bộ nhớ lần nữa).
    let mut seen = HashSet::new();
    errors.retain(|error| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        error.message.hash(&mut hasher);
        serde_json::to_string(&error.path).unwrap_or_default().hash(&mut hasher);
        error.locations.first().map(|position| (position.line, position.column)).hash(&mut hasher);
        seen.insert(hasher.finish())
    });
    // Lỗi ở field gốc (path một bước: chưa chạy, đã làm nhưng bỏ kết quả, vượt số lời gọi…) lên đầu và luôn giữ —
    // client cần chúng để biết field nào đã chạy; số của chúng không quá số field gốc (đã có trần). Sắp ổn định.
    errors.sort_by_key(|error| error.path.len() != 1);
    let roots = errors.iter().take_while(|error| error.path.len() == 1).count();
    let mut kept = 0usize;
    let mut bytes = 0usize;
    for error in errors.iter_mut() {
        if kept >= roots && (kept >= max || bytes >= MAX_ERROR_BYTES) {
            break;
        }
        if error.message.len() > MAX_MESSAGE_BYTES {
            let mut cut = MAX_MESSAGE_BYTES;
            while !error.message.is_char_boundary(cut) {
                cut -= 1;
            }
            error.message.truncate(cut);
            error.message.push('…');
        }
        bytes = bytes.saturating_add(error.message.len());
        kept += 1;
    }
    let omitted = errors.len().saturating_sub(kept);
    errors.truncate(kept);
    omitted
}

// Số byte của `text` trong JSON đã serialize (không kể hai dấu nháy): `serde_json` viết ký tự điều khiển thành `\uXXXX`
// (6 byte; riêng `\b \t \n \f \r` 2 byte), `"` và `\` thành 2 byte. Đếm theo `len()` thì chuỗi toàn ký tự điều khiển
// ra gấp 6 lần ngân sách. Mọi chỗ ước cỡ chuỗi (ngân sách lúc dựng, trần cuối) dùng chung hàm này.
pub(crate) fn escaped_len(text: &str) -> usize {
    text.bytes()
        .map(|byte| match byte {
            b'"' | b'\\' | 0x08 | b'\t' | b'\n' | 0x0C | b'\r' => 2,
            0..0x20 => 6,
            _ => 1,
        })
        .fold(0usize, usize::saturating_add)
}

// Cỡ JSON (byte, gần đúng) của `value` khi serialize, dừng đếm khi vượt `cap`. Duyệt bằng ngăn xếp (không đệ quy:
// giá trị lồng sâu không làm tràn stack). Lớp chặn cuối trước khi serialize: các field tính phí lúc dựng
// (`Caller::charge`), nhưng phần thư viện tự trả (introspection, `__typename`) hay chỗ tính thiếu vẫn bị chặn ở đây.
pub(crate) fn json_size(value: &async_graphql::Value, cap: usize) -> usize {
    use async_graphql::Value;
    let mut stack = vec![value];
    let mut total = 0usize;
    while let Some(value) = stack.pop() {
        if total > cap {
            break;
        }
        // Dấu phân cách / ngoặc: một byte mỗi giá trị.
        total = total.saturating_add(1);
        match value {
            Value::Null | Value::Boolean(_) => total = total.saturating_add(4),
            Value::Number(_) | Value::Enum(_) => total = total.saturating_add(20),
            Value::String(text) => {
                total = total.saturating_add(escaped_len(text).saturating_add(2))
            }
            Value::Binary(bytes) => total = total.saturating_add(bytes.len().saturating_mul(4)),
            Value::List(items) => {
                total = total.saturating_add(1);
                stack.extend(items.iter());
            }
            Value::Object(map) => {
                total = total.saturating_add(1);
                for (key, value) in map {
                    total = total.saturating_add(escaped_len(key).saturating_add(3));
                    stack.push(value);
                }
            }
        }
    }
    total
}

// Một câu lỗi dài nhất, và tổng độ dài câu lỗi của một response (phần còn lại gộp thành `graphql_too_many_errors`).
const MAX_MESSAGE_BYTES: usize = 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;

// Lỗi của chính GraphQL (không phải lỗi REST của một field) nhận `extensions.code`; lỗi đã có mã giữ nguyên. Lỗi
// thư viện báo được gắn `Error` của kernel làm nguồn để `localize` dịch như lỗi tự tạo.
pub(crate) fn classify_errors(errors: &mut [ServerError]) {
    for error in errors {
        let has_code =
            error.extensions.as_ref().is_some_and(|extensions| extensions.get("code").is_some());
        if has_code {
            continue;
        }
        let kernel = if error.message.contains("too complex") {
            super::execute::library_error(LibraryError::TooComplex, &error.message)
        } else if error.path.is_empty() {
            super::execute::library_error(LibraryError::InvalidQuery, &error.message)
        } else {
            // Câu của thư viện có thể nêu tên kiểu Rust bên trong: chỉ ghi log, trả câu chung.
            tracing::warn!(error = %error.message, "GraphQL field failed inside the library");
            super::execute::could_not_answer()
        };
        let mut extensions = error.extensions.take().unwrap_or_else(ErrorExtensionValues::default);
        extensions.set("code", kernel.code());
        error.extensions = Some(extensions);
        error.message = kernel.message();
        error.source = Some(std::sync::Arc::new(kernel));
    }
}

// Dịch câu của lỗi GraphQL mang `Error` của kernel (lỗi tự tạo, lỗi thư viện đã phân loại) theo `code`, như lớp
// ngôn ngữ của REST. Lỗi REST của field đã được dịch bên trong router con (theo `Accept-Language` chép sang).
pub(crate) fn localize(
    errors: &mut [ServerError],
    translations: &Translations,
    language: Language,
) {
    if language == Language::En {
        return;
    }
    for error in errors {
        if let Some(kernel) = error.source::<Error>() {
            error.message = translations.message(kernel, language);
        }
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
    fn do_dai_chuoi_sau_escape() {
        assert_eq!(escaped_len("abc"), 3);
        assert_eq!(escaped_len("a\"b\\c"), 7);
        assert_eq!(escaped_len("\n\t\r\u{8}\u{c}"), 10);
        assert_eq!(escaped_len("\u{1}\u{1f}"), 12);
        assert_eq!(escaped_len("\u{7f}é"), 3);
        let text = "\u{1}\"é\n".repeat(50);
        assert_eq!(escaped_len(&text), serde_json::to_string(&text).unwrap().len() - 2);
    }

    #[test]
    fn do_long_bo_qua_chuoi_va_comment() {
        assert_eq!(scan("{ a { b } }").deepest, 2);
        assert_eq!(scan("{ a(x: [[1]]) }").deepest, 4);
        assert_eq!(scan("{ a(x: \"[[[[{{\\\"\") }").deepest, 2);
        assert_eq!(scan("# {{{{{\n{ a }").deepest, 1);
        assert_eq!(scan("{ a(x: \"\"\"[[[ \\\"\"\" [[[\"\"\") }").deepest, 2);
        let deep = format!("{{ a(x: {}1{}) }}", "[".repeat(5000), "]".repeat(5000));
        assert_eq!(scan(&deep).deepest, 5002);
        // `"""` không đóng: dừng quét ngay ở đó, báo `unclosed_block` (endpoint từ chối trước khi parse).
        let unclosed =
            format!("{{ a(x: [\"\"\" \" {}1{} ]) }}", "[".repeat(3000), "]".repeat(3000));
        assert!(scan(&unclosed).unclosed_block);
        assert!(!scan("{ a(x: \"\"\"x\"\"\") }").unclosed_block);
        // Nhiều `"""` không đóng nối nhau (`\"""` là dấu nháy thoát trong chuỗi khối): một lượt tuyến tính.
        let many = format!("{{ a }} {}", "\\\"\"\"".repeat(200_000));
        let started = std::time::Instant::now();
        assert!(scan(&many).unclosed_block);
        // Quét lại từ mỗi `"""` thì mất nhiều phút: mức này chỉ phân biệt hai cách, không đo tốc độ máy.
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        // Chuỗi thường bị xuống dòng cắt: ngoặc dòng sau vẫn đếm.
        assert_eq!(scan("{ a(x: \"abc\n[[[1]]]) }").deepest, 5);
    }

    #[test]
    fn fragment_bomb_tinh_tuyen_tinh() {
        let mut query = String::from("query { ...F0 }");
        for index in 0..60 {
            query.push_str(&format!(
                " fragment F{index} on Query {{ ...F{} ...F{} a }}",
                index + 1,
                index + 1
            ));
        }
        query.push_str(" fragment F60 on Query { a }");
        let document = async_graphql::parser::parse_query(&query).unwrap();
        assert!(expanded_size(&document, 1000) > 1000);
        let small = async_graphql::parser::parse_query(
            "query { ...F a { b } } fragment F on Query { c d }",
        )
        .unwrap();
        // a, b, c, d + spread `...F`.
        assert_eq!(expanded_size(&small, 1000), 5);
        // Fragment bomb không có field nào: các lần mở spread vẫn tính.
        let mut empty = String::from("{ ...F28 } fragment F0 on Query { ...Missing }");
        for index in 1..=28 {
            empty
                .push_str(&format!(" fragment F{index} on Query {{ ...F{0} ...F{0} }}", index - 1));
        }
        let document = async_graphql::parser::parse_query(&empty).unwrap();
        assert!(expanded_size(&document, 1000) > 1000);
        // Đối số và literal của field trong fragment mở nhiều lần nhân lên.
        let literal = format!("[{}]", "1, ".repeat(200));
        let heavy = format!(
            "{{ ...G ...G2 }} fragment G2 on Query {{ ...G }} fragment G on Query {{ a(x: {literal}) b(x: {literal}) c(x: {literal}) }}"
        );
        let document = async_graphql::parser::parse_query(&heavy).unwrap();
        assert!(expanded_size(&document, 1000) > 1000);
        // Đối số của directive trên spread cũng nhân theo số lần mở.
        let skip =
            format!("@skip({})", (0..600).map(|index| format!("x{index}: 1 ")).collect::<String>());
        let directive = format!(
            "{{ ...G ...G2 }} fragment G2 on Query {{ ...G }} fragment G on Query {{ ...H {skip} }} fragment H on Query {{ a }}"
        );
        let document = async_graphql::parser::parse_query(&directive).unwrap();
        assert!(expanded_size(&document, 1000) > 1000);
    }

    #[test]
    fn ten_dai_nhat_bo_qua_chuoi_va_comment() {
        assert_eq!(scan("query Abc($x: Int) { f }").longest_name, 5);
        assert_eq!(scan("{ f(x: \"aaaaaaaaaa\") } # bbbbbbbbbbbb").longest_name, 1);
        let long = format!("query {}($v: Int) {{ a }}", "N".repeat(30_000));
        assert_eq!(scan(&long).longest_name, 30_000);
    }

    #[test]
    fn co_json_cua_gia_tri() {
        let value =
            async_graphql::Value::from_json(serde_json::json!({"a": ["xy", 1, null]})).unwrap();
        let exact = serde_json::to_string(&value).unwrap().len();
        let counted = json_size(&value, usize::MAX);
        assert!(counted >= exact, "{counted} < {exact}");
        // Dừng sớm khi vượt trần (không duyệt hết).
        let big = async_graphql::Value::List(vec![async_graphql::Value::from("x"); 1_000_000]);
        assert!(json_size(&big, 1000) > 1000);
        assert!(json_size(&big, 1000) < 2000);
    }

    #[test]
    fn dem_token_truoc_khi_parse() {
        // `{`, `a`, `(`, `x`, `:`, `[`, `[`, `]`, `[`, `]`, `]`, `)`, `}`
        assert_eq!(scan("{ a(x: [[], []]) }").tokens, 13);
        // Chuỗi một token; dấu cách, dấu phẩy không tính; comment một token (phần trong comment không tính).
        assert_eq!(scan("{ a(x: \"[[[ ]]]\") } # [[[[").tokens, 9);
        // Mỗi comment (cùng xuống dòng kết thúc nó) và mỗi xuống dòng trần một token: thân toàn `#` và xuống dòng chạm
        // trần như mọi token khác.
        assert_eq!(scan(&"#\n".repeat(1000)).tokens, 1000);
        assert_eq!(scan(&"\n".repeat(1000)).tokens, 1000);
        assert_eq!(scan(&format!("{{ a }}{}", " ,\t".repeat(1000))).tokens, 3);
        assert_eq!(scan("{ b(x: \"\"\"[[]]\"\"\") }").tokens, 8);
        assert_eq!(scan(&"[] ".repeat(1000)).tokens, 2000);
    }

    #[test]
    fn cat_cau_loi_dai_va_tong_do_dai() {
        let mut errors: Vec<ServerError> = (0..200)
            .map(|index| ServerError::new(format!("{index} {}", "x".repeat(5000)), None))
            .collect();
        let omitted = trim_errors(&mut errors, 50);
        let total: usize = errors.iter().map(|error| error.message.len()).sum();
        assert!(errors.iter().all(|error| error.message.len() <= MAX_MESSAGE_BYTES + 3));
        assert!(total <= MAX_ERROR_BYTES + MAX_MESSAGE_BYTES + 3, "{total}");
        assert_eq!(omitted + errors.len(), 200);
        let mut same = vec![ServerError::new("a", None), ServerError::new("a", None)];
        assert_eq!(trim_errors(&mut same, 50), 0);
        assert_eq!(same.len(), 1);
    }

    #[test]
    fn giu_loi_field_goc_khi_cat() {
        // 100 lỗi sâu (field con) đứng trước 20 lỗi field gốc: cắt vẫn giữ đủ 20 lỗi gốc, đặt lên đầu.
        let mut errors: Vec<ServerError> = (0..100)
            .map(|index| {
                let mut error =
                    ServerError::new(format!("deep {index} {}", "x".repeat(3000)), None);
                error.path = vec![
                    async_graphql::PathSegment::Field("a".to_owned()),
                    async_graphql::PathSegment::Index(index),
                ];
                error
            })
            .chain((0..20).map(|index| {
                let mut error = ServerError::new(format!("root {index}"), None);
                error.path = vec![async_graphql::PathSegment::Field(format!("w{index}"))];
                error
            }))
            .collect();
        let omitted = trim_errors(&mut errors, 10);
        assert_eq!(omitted + errors.len(), 120);
        assert!(errors.len() >= 20);
        assert!(errors.iter().take(20).all(|error| error.message.starts_with("root ")));
    }

    #[test]
    fn dem_moi_phan_viet_ra() {
        let document = async_graphql::parser::parse_query(
            "query Q($v: Int @a) @b(x: 1) { f(a: 1, b: 2) @c @d(y: 2) { g @e } ...F ... @h { i } } \
             fragment F on Query @k { j(z: 3) }",
        )
        .unwrap();
        // $v (1) + $v@a (1) + @b(x) (2) + f (1) + f(a, b) (2) + @c (1) + @d(y) (2) + g (1) + @e (1) + ...F (1) +
        // ... (1) + @h (1) + i (1) + @k (1) + j (1) + j(z) (1).
        assert_eq!(written_parts(&document, 1000), 19);
        let repeated = format!("{{ a {} }}", "@skip(if: true) ".repeat(4000));
        let document = async_graphql::parser::parse_query(&repeated).unwrap();
        assert!(written_parts(&document, 1000) > 1000);
        // Fragment không dùng và spread tới fragment không có cũng tính (kiểm độc lập).
        let unused = format!("{{ __typename }} fragment F on Query {{ {} }}", "a ".repeat(3000));
        let document = async_graphql::parser::parse_query(&unused).unwrap();
        assert!(written_parts(&document, 1000) > 1000);
        let missing = format!("{{ __typename {} }}", "...A ".repeat(3000));
        let document = async_graphql::parser::parse_query(&missing).unwrap();
        assert!(written_parts(&document, 1000) > 1000);
    }

    #[test]
    fn dem_field_goc_ke_ca_alias_va_fragment() {
        assert_eq!(fields("{ a b c: a }", None), Some(3));
        assert_eq!(fields("query { ...F x } fragment F on Query { a b }", None), Some(3));
        assert_eq!(fields("{ ... on Query { a b } }", None), Some(2));
        assert_eq!(fields("query A { a } query B { a b }", Some("B")), Some(2));
        assert_eq!(fields("query A { a } query B { a b }", None), None);
        assert_eq!(fields("query { ...F } fragment F on Query { ...F a }", None), Some(1));
        // Spread lặp lại tính mỗi lần (thư viện chạy mọi lần).
        assert_eq!(
            fields(
                "{ ...F1 } fragment F1 on Query { ...F0 ...F0 } fragment F0 on Query { a b }",
                None
            ),
            Some(4)
        );
    }
}
