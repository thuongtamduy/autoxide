// Cache kết quả của câu chỉ hỏi introspection. Schema không đổi sau khi máy chủ khởi động và không khác theo người
// gọi, nên cùng một câu introspection luôn ra cùng một câu trả lời — mà dựng nó tốn CPU (câu chuẩn của client GraphQL
// trả cả schema, hàng MB). Câu đã gặp trả lại bản đã serialize, không chạy lại.
//
// Khoá là dạng chuẩn của operation: fragment mở ra tại chỗ, biến thay bằng giá trị, bỏ dấu cách, dấu phẩy, comment và
// tên operation — viết lại câu cũ theo cách khác (thêm dấu cách, đổi tên fragment) vẫn trúng cache. Chỉ lưu câu trả lời
// không có lỗi; số mục và tổng byte có trần.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::sync::Arc;

use async_graphql::Variables;
use async_graphql::parser::types::{
    Directive, ExecutableDocument, OperationType, Selection, SelectionSet,
};
use async_graphql::{Name, Positioned};
use axum::body::Bytes;

// Số mục, tổng byte và cỡ một mục lớn nhất của cache. Câu chuẩn của client (~2 MB với schema hiện tại) vừa vài mục.
const MAX_ENTRIES: usize = 32;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_ENTRY_BYTES: usize = 8 * 1024 * 1024;
// Khoá dài nhất: câu introspection viết tay ngắn hơn nhiều; câu dài hơn thì không cache (chạy như thường).
const MAX_KEY_BYTES: usize = 32 * 1024;

#[derive(Default)]
pub(crate) struct IntrospectionCache {
    // Mục cũ nhất ở đầu; đầy thì bỏ từ đầu.
    entries: std::sync::Mutex<VecDeque<(String, Bytes)>>,
    // Single-flight: mỗi khoá đang được dựng một khoá chờ, kèm số request đang giữ hay chờ nó; request cùng khoá chờ
    // lần dựng đầu rồi đọc cache. Mục bị gỡ khi số đó về 0.
    flights: std::sync::Mutex<HashMap<String, Slot>>,
}

// Khoá chờ của một khoá cache và số request đang giữ hay chờ nó.
type Slot = (Arc<tokio::sync::Mutex<()>>, usize);

// Lượt dựng của một khoá: có ngay khi bắt đầu chờ, nên request bị huỷ lúc đang chờ (client ngắt, hết giờ) cũng trả
// lại phần của nó. Bỏ đi thì nhả khoá chờ và gỡ mục khỏi bảng khi không còn ai giữ hay chờ.
pub(crate) struct Flight<'a> {
    cache: &'a IntrospectionCache,
    key: String,
    // Đã tính vào số đếm của mục trong bảng (bảng hỏng thì không).
    counted: bool,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        // Nhả khoá trước: request kế đang chờ được chạy.
        drop(self.guard.take());
        if !self.counted {
            return;
        }
        if let Ok(mut flights) = self.cache.flights.lock()
            && let Some(slot) = flights.get_mut(&self.key)
        {
            slot.1 = slot.1.saturating_sub(1);
            if slot.1 == 0 {
                flights.remove(&self.key);
            }
        }
    }
}

impl IntrospectionCache {
    pub(crate) fn get(&self, key: &str) -> Option<Bytes> {
        let entries = self.entries.lock().ok()?;
        entries.iter().find(|(found, _)| found == key).map(|(_, body)| body.clone())
    }

    // Chờ tới lượt dựng `key` (request khác cùng khoá đang dựng thì chờ nó xong); sau đó đọc lại cache.
    pub(crate) async fn flight(&self, key: &str) -> Flight<'_> {
        let lock = match self.flights.lock() {
            Ok(mut flights) => {
                let slot = flights.entry(key.to_owned()).or_default();
                slot.1 += 1;
                Some(slot.0.clone())
            }
            Err(_) => None,
        };
        // `flight` tạo TRƯỚC `.await`: future bị huỷ lúc đang chờ thì `flight` bị drop và trả lại số đếm.
        let mut flight =
            Flight { cache: self, key: key.to_owned(), counted: lock.is_some(), guard: None };
        if let Some(lock) = lock {
            flight.guard = Some(lock.lock_owned().await);
        }
        flight
    }

    pub(crate) fn put(&self, key: String, body: Bytes) {
        if body.len() > MAX_ENTRY_BYTES {
            return;
        }
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        if entries.iter().any(|(found, _)| *found == key) {
            return;
        }
        let mut total: usize = entries.iter().map(|(key, body)| key.len() + body.len()).sum();
        total += key.len() + body.len();
        while !entries.is_empty() && (entries.len() >= MAX_ENTRIES || total > MAX_TOTAL_BYTES) {
            if let Some((key, body)) = entries.pop_front() {
                total -= key.len() + body.len();
            }
        }
        entries.push_back((key, body));
    }
}

// Khoá cache của document (đã gọn còn một operation, `prune`) khi nó là query mà mọi field gốc là introspection
// (`__schema`, `__type`, `__typename`, có ít nhất một trong hai field đầu); `None` khi không cache được (field dữ
// liệu, mutation, biến thiếu, fragment vòng, khoá quá dài).
pub(crate) fn cache_key(document: &ExecutableDocument, variables: &Variables) -> Option<String> {
    let mut operations = document.operations.iter();
    let (_, operation) = operations.next()?;
    if operations.next().is_some() || operation.node.ty != OperationType::Query {
        return None;
    }
    // Giá trị của mỗi biến: gửi kèm, không thì giá trị mặc định khai trong operation.
    let mut values = Variables::default();
    for definition in &operation.node.variable_definitions {
        let name = &definition.node.name.node;
        let value = variables
            .get(name)
            .cloned()
            .or_else(|| definition.node.default_value.as_ref().map(|value| value.node.clone()))?;
        values.insert(name.clone(), value);
    }
    let mut writer = Writer { document, out: String::new(), busy: HashSet::new() };
    let mut introspection = false;
    if !writer.root(&operation.node.selection_set.node, &mut introspection)? || !introspection {
        return None;
    }
    writer.set(&operation.node.selection_set.node)?;
    // Giá trị các biến khai báo, theo tên (thứ tự cố định); biến gửi thừa không vào khoá.
    for (name, value) in values.iter() {
        let _ = write!(writer.out, "${name}={value} ");
    }
    (writer.out.len() <= MAX_KEY_BYTES).then_some(writer.out)
}

struct Writer<'a> {
    document: &'a ExecutableDocument,
    out: String,
    busy: HashSet<&'a str>,
}

impl<'a> Writer<'a> {
    // Mọi field gốc (mở fragment) là introspection? `introspection` thành `true` khi gặp `__schema` hay `__type`.
    fn root(&mut self, set: &'a SelectionSet, introspection: &mut bool) -> Option<bool> {
        for selection in &set.items {
            let ok = match &selection.node {
                Selection::Field(field) => match field.node.name.node.as_str() {
                    "__schema" | "__type" => {
                        *introspection = true;
                        true
                    }
                    "__typename" => true,
                    _ => false,
                },
                Selection::InlineFragment(fragment) => {
                    self.root(&fragment.node.selection_set.node, introspection)?
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    let fragment = self.document.fragments.get(name)?;
                    if !self.busy.insert(name) {
                        return None;
                    }
                    let ok = self.root(&fragment.node.selection_set.node, introspection)?;
                    self.busy.remove(name);
                    ok
                }
            };
            if !ok {
                return Some(false);
            }
        }
        Some(true)
    }

    fn set(&mut self, set: &'a SelectionSet) -> Option<()> {
        self.out.push('{');
        for selection in &set.items {
            match &selection.node {
                Selection::Field(field) => {
                    let field = &field.node;
                    if let Some(alias) = &field.alias {
                        let _ = write!(self.out, "{}:", alias.node);
                    }
                    self.out.push_str(&field.name.node);
                    self.arguments(&field.arguments);
                    self.directives(&field.directives)?;
                    if !field.selection_set.node.items.is_empty() {
                        self.set(&field.selection_set.node)?;
                    }
                }
                Selection::InlineFragment(fragment) => {
                    self.out.push_str("...");
                    if let Some(condition) = &fragment.node.type_condition {
                        let _ = write!(self.out, "on {}", condition.node.on.node);
                    }
                    self.directives(&fragment.node.directives)?;
                    self.set(&fragment.node.selection_set.node)?;
                }
                // Mở tại chỗ như một inline fragment: tên fragment không vào khoá.
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    let fragment = self.document.fragments.get(name)?;
                    if !self.busy.insert(name) {
                        return None;
                    }
                    let _ = write!(self.out, "...on {}", fragment.node.type_condition.node.on.node);
                    self.directives(&spread.node.directives)?;
                    self.directives(&fragment.node.directives)?;
                    self.set(&fragment.node.selection_set.node)?;
                    self.busy.remove(name);
                }
            }
            self.out.push(' ');
            if self.out.len() > MAX_KEY_BYTES {
                return None;
            }
        }
        self.out.push('}');
        Some(())
    }

    // Giá trị viết như trong query (biến giữ `$tên`; giá trị của biến nối vào cuối khoá).
    fn arguments<V: std::fmt::Display>(&mut self, arguments: &[(Positioned<Name>, Positioned<V>)]) {
        if arguments.is_empty() {
            return;
        }
        self.out.push('(');
        for (name, value) in arguments {
            let _ = write!(self.out, "{}:{} ", name.node, value.node);
        }
        self.out.push(')');
    }

    fn directives(&mut self, directives: &[Positioned<Directive>]) -> Option<()> {
        for directive in directives {
            let _ = write!(self.out, "@{}", directive.node.name.node);
            self.arguments(&directive.node.arguments);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(query: &str, variables: serde_json::Value) -> Option<String> {
        let document = async_graphql::parser::parse_query(query).unwrap();
        cache_key(&document, &Variables::from_json(variables))
    }

    #[tokio::test]
    async fn huy_luc_dang_cho_khong_bo_lai_muc() {
        let cache = IntrospectionCache::default();
        let first = cache.flight("k").await;
        // Request thứ hai bắt đầu chờ rồi bị huỷ, đúng lúc request đầu vừa nhả mà nó chưa được chạy lại.
        let mut second = Box::pin(cache.flight("k"));
        assert!(futures_util::poll!(second.as_mut()).is_pending());
        drop(first);
        drop(second);
        assert!(cache.flights.lock().unwrap().is_empty());
        // Chờ bình thường: xong thì bảng cũng rỗng.
        let first = cache.flight("k").await;
        let mut second = Box::pin(cache.flight("k"));
        assert!(futures_util::poll!(second.as_mut()).is_pending());
        drop(first);
        drop(second.await);
        assert!(cache.flights.lock().unwrap().is_empty());
    }

    #[test]
    fn khoa_chuan_hoa_cach_viet() {
        let plain = key("{ __schema { types { name } } }", serde_json::json!({})).unwrap();
        // Dấu cách, dấu phẩy, comment, tên operation, tên fragment không đổi khoá.
        let written = key(
            "query Q # comment\n{ __schema { ...F , } } fragment F on __Schema { types { name } }",
            serde_json::json!({}),
        )
        .unwrap();
        let other = key(
            "query R { __schema { ...G } } fragment G on __Schema { types {\n name } }",
            serde_json::json!({}),
        )
        .unwrap();
        assert_eq!(written, other);
        assert_ne!(plain, written, "fragment có điều kiện kiểu vẫn là một phần của câu");
        assert_eq!(plain, key("{__schema{types{name}}}", serde_json::json!({})).unwrap());
        // Alias, field, đối số khác thì khoá khác.
        assert_ne!(
            plain,
            key("{ __schema { types { n: name } } }", serde_json::json!({})).unwrap()
        );
        // Giá trị biến (gửi kèm hay mặc định) vào khoá; biến gửi thừa không vào.
        let sent = key(
            "query($n: String!) { __type(name: $n) { name } }",
            serde_json::json!({ "n": "Query", "extra": 1 }),
        )
        .unwrap();
        let default = key(
            "query($n: String! = \"Query\") { __type(name: $n) { name } }",
            serde_json::json!({}),
        )
        .unwrap();
        assert_eq!(sent, default);
        let other = key(
            "query($n: String!) { __type(name: $n) { name } }",
            serde_json::json!({ "n": "Mutation" }),
        )
        .unwrap();
        assert_ne!(sent, other);
    }

    #[test]
    fn chi_cache_cau_toan_introspection() {
        assert!(key("{ __typename }", serde_json::json!({})).is_none());
        assert!(key("{ __schema { types { name } } kernel_x }", serde_json::json!({})).is_none());
        assert!(key("mutation { __typename }", serde_json::json!({})).is_none());
        assert!(
            key("query($n: String!) { __type(name: $n) { name } }", serde_json::json!({}))
                .is_none()
        );
        assert!(key("{ ...F } fragment F on Query { ...F }", serde_json::json!({})).is_none());
        let long = format!("{{ __type(name: \"{}\") {{ name }} }}", "x".repeat(MAX_KEY_BYTES));
        assert!(key(&long, serde_json::json!({})).is_none());
    }

    #[test]
    fn cache_co_tran() {
        let cache = IntrospectionCache::default();
        cache.put("a".to_owned(), Bytes::from_static(b"1"));
        assert_eq!(cache.get("a").unwrap(), Bytes::from_static(b"1"));
        assert!(cache.get("b").is_none());
        for index in 0..MAX_ENTRIES {
            cache.put(format!("k{index}"), Bytes::from_static(b"x"));
        }
        assert!(cache.get("a").is_none(), "mục cũ nhất bị bỏ khi đầy");
        assert_eq!(cache.entries.lock().unwrap().len(), MAX_ENTRIES);
        let big = Bytes::from(vec![b'x'; MAX_ENTRY_BYTES / 2 + 1]);
        cache.put("big1".to_owned(), big.clone());
        cache.put("big2".to_owned(), big.clone());
        cache.put("big3".to_owned(), big);
        let total: usize =
            cache.entries.lock().unwrap().iter().map(|(key, body)| key.len() + body.len()).sum();
        assert!(total <= MAX_TOTAL_BYTES);
        cache.put("huge".to_owned(), Bytes::from(vec![b'x'; MAX_ENTRY_BYTES + 1]));
        assert!(cache.get("huge").is_none());
    }
}
