//! Việc mẫu của bộ eval agent: đọc file `crates/app/evals/agent/tasks/*.json`, thay chỗ giữ `{{tên/pointer}}`, so
//! khớp kết quả kiểm. Chỉ là dữ liệu và hàm thuần — không gọi máy chủ.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

/// Thư mục chứa việc mẫu (mỗi việc một file).
pub(crate) fn tasks_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/agent/tasks")
}

/// Việc agent làm qua bề mặt nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Surface {
    Mcp,
    Rest,
}

/// Một việc mẫu. Trường nào cũng bắt buộc trừ khi có `default`: file viết sai thì đọc hỏng ngay.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Task {
    /// Mã ổn định, trùng tên file (không có `.json`).
    pub(crate) id: String,
    pub(crate) surface: Surface,
    /// Lời giao việc cho agent, như người dùng nói.
    pub(crate) instruction: String,
    /// Permission của token agent trong việc này.
    pub(crate) permissions: Vec<String>,
    #[serde(default = "default_max_steps")]
    pub(crate) max_steps: usize,
    /// Dữ liệu dựng sẵn trước khi agent bắt đầu (gọi REST bằng token quản trị).
    #[serde(default)]
    pub(crate) setup: Vec<Call>,
    /// Kiểm trạng thái máy chủ sau khi agent xong: chỉ đạt khi mọi điều kiện đúng.
    pub(crate) check: Check,
    /// Chuỗi hành động đúng, mô hình giả phát lại trong CI (dạng gọn ở `agent::scripted`); bước có `expect` (mẫu
    /// khớp kết quả, vd `{"status": 422}`) thì kết quả thật phải khớp — kịch bản cố ý đi qua lỗi rồi sửa.
    pub(crate) script: Vec<Value>,
}

fn default_max_steps() -> usize {
    12
}

/// Một request REST của phần dựng sẵn hay phần kiểm.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Call {
    /// `METHOD /path?query`.
    pub(crate) request: String,
    #[serde(default)]
    pub(crate) headers: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) body: Option<Value>,
    /// Gửi lặp `repeat` lần; `{{i}}` là số lần (từ 1).
    #[serde(default = "one")]
    pub(crate) repeat: usize,
    /// Mã HTTP mong đợi (mặc định: mọi mã 2xx).
    #[serde(default)]
    pub(crate) status: Option<u16>,
    #[serde(default)]
    pub(crate) assert: Vec<Assertion>,
    /// Lưu thân response (hay phần tử `select` chọn) dưới tên này cho các request sau.
    #[serde(default)]
    pub(crate) save: Option<String>,
    #[serde(default)]
    pub(crate) select: Option<Select>,
}

fn one() -> usize {
    1
}

/// Chọn phần tử đầu tiên của mảng `from` khớp `where`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Select {
    pub(crate) from: String,
    #[serde(rename = "where")]
    pub(crate) matching: Value,
}

/// Điều kiện trên thân response, tại JSON pointer `at`. Đúng một trong các trường còn lại.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Assertion {
    pub(crate) at: String,
    #[serde(default)]
    pub(crate) equals: Option<Value>,
    /// Mảng có ít nhất một phần tử khớp (xem [`matches`]).
    #[serde(default)]
    pub(crate) some: Option<Value>,
    /// Mảng không có phần tử nào khớp.
    #[serde(default)]
    pub(crate) none: Option<Value>,
    #[serde(default)]
    pub(crate) length: Option<usize>,
}

/// Phần kiểm của một việc.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Check {
    /// Câu trả lời cuối của agent phải chứa từng chuỗi (không phân biệt hoa thường) — cho việc đọc.
    #[serde(default)]
    pub(crate) answer_contains: Vec<String>,
    #[serde(default)]
    pub(crate) requests: Vec<Call>,
}

impl Assertion {
    /// `None`: đúng; `Some(lý do)`: sai.
    pub(crate) fn failure(&self, body: &Value) -> Option<String> {
        let at = &self.at;
        let Some(value) = body.pointer(at) else {
            return Some(format!("`{at}` is missing"));
        };
        if let Some(expected) = &self.equals
            && value != expected
        {
            return Some(format!("`{at}` is {value}, expected {expected}"));
        }
        let items = value.as_array();
        if let Some(pattern) = &self.some
            && !items.is_some_and(|items| items.iter().any(|item| matches(pattern, item)))
        {
            return Some(format!("no item of `{at}` matches {pattern}"));
        }
        if let Some(pattern) = &self.none
            && items.is_some_and(|items| items.iter().any(|item| matches(pattern, item)))
        {
            return Some(format!("an item of `{at}` matches {pattern}"));
        }
        if let Some(length) = self.length
            && items.map(Vec::len) != Some(length)
        {
            return Some(format!("`{at}` does not have {length} items"));
        }
        None
    }

    fn kinds(&self) -> usize {
        [self.equals.is_some(), self.some.is_some(), self.none.is_some(), self.length.is_some()]
            .into_iter()
            .filter(|set| *set)
            .count()
    }
}

/// `actual` chứa `pattern`: object thì mọi khoá của mẫu khớp; mảng thì mỗi phần tử của mẫu khớp một phần tử nào
/// đó; còn lại phải bằng nhau.
pub(crate) fn matches(pattern: &Value, actual: &Value) -> bool {
    match (pattern, actual) {
        (Value::Object(pattern), Value::Object(actual)) => pattern
            .iter()
            .all(|(key, want)| actual.get(key).is_some_and(|have| matches(want, have))),
        (Value::Array(pattern), Value::Array(actual)) => {
            pattern.iter().all(|want| actual.iter().any(|have| matches(want, have)))
        }
        _ => pattern == actual,
    }
}

impl Select {
    pub(crate) fn pick<'a>(&self, body: &'a Value) -> Option<&'a Value> {
        body.pointer(&self.from)?.as_array()?.iter().find(|item| matches(&self.matching, item))
    }
}

/// Thay mọi `{{tên/pointer}}` trong `value` bằng giá trị đã lưu. Chuỗi chỉ gồm một chỗ giữ nhận nguyên giá trị
/// (số, object…); chỗ giữ nằm giữa chuỗi thì thành chữ.
pub(crate) fn fill(value: &Value, vars: &HashMap<String, Value>) -> Result<Value, String> {
    Ok(match value {
        Value::String(text) => fill_text(text, vars)?,
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| fill(item, vars)).collect::<Result<_, _>>()?)
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| Ok((key.clone(), fill(item, vars)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// [`fill`] cho một chuỗi, kết quả luôn là chữ.
pub(crate) fn fill_str(text: &str, vars: &HashMap<String, Value>) -> Result<String, String> {
    Ok(match fill_text(text, vars)? {
        Value::String(text) => text,
        other => other.to_string(),
    })
}

fn fill_text(text: &str, vars: &HashMap<String, Value>) -> Result<Value, String> {
    if let Some(inner) = text.strip_prefix("{{").and_then(|rest| rest.strip_suffix("}}"))
        && !inner.contains("{{")
    {
        return lookup(inner, vars).cloned();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find("}}").ok_or_else(|| format!("unclosed `{{{{` in `{text}`"))?;
        match lookup(&after[..end], vars)? {
            Value::String(value) => out.push_str(value),
            other => out.push_str(&other.to_string()),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(Value::String(out))
}

fn lookup<'a>(reference: &str, vars: &'a HashMap<String, Value>) -> Result<&'a Value, String> {
    let (name, pointer) = match reference.find('/') {
        Some(at) => (&reference[..at], &reference[at..]),
        None => (reference, ""),
    };
    vars.get(name)
        .and_then(|value| value.pointer(pointer))
        .ok_or_else(|| format!("`{{{{{reference}}}}}` has no value"))
}

/// Đọc mọi việc mẫu, sắp theo mã.
pub(crate) fn load() -> Result<Vec<Task>, String> {
    let dir = tasks_dir();
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut tasks = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let task: Task =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        tasks.push((path, task));
    }
    tasks.sort_by(|a, b| a.1.id.cmp(&b.1.id));
    let mut problems = Vec::new();
    for (path, task) in &tasks {
        problems.extend(task.problems(path).into_iter().map(|p| format!("{}: {p}", task.id)));
    }
    if problems.is_empty() {
        Ok(tasks.into_iter().map(|(_, task)| task).collect())
    } else {
        Err(problems.join("\n"))
    }
}

impl Task {
    /// Lỗi hình thức không cần máy chủ (phần đối chiếu tool / endpoint ở test của `mod.rs`).
    fn problems(&self, path: &Path) -> Vec<String> {
        let mut problems = Vec::new();
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(self.id.as_str()) {
            problems.push("the file name must be `<id>.json`".to_owned());
        }
        if self.check.requests.is_empty() && self.check.answer_contains.is_empty() {
            problems.push("`check` must hold at least one request or `answer_contains`".to_owned());
        }
        if self.instruction.trim().is_empty() || self.permissions.is_empty() {
            problems.push("`instruction` and `permissions` must not be empty".to_owned());
        }
        if self.script.is_empty() || self.script.len() > self.max_steps {
            problems.push("`script` must have 1 to `max_steps` actions".to_owned());
        }
        for call in self.setup.iter().chain(&self.check.requests) {
            if call.request.split_once(' ').is_none_or(|(_, path)| !path.starts_with("/api/v1/")) {
                problems.push(format!("`{}` must be `METHOD /api/v1/...`", call.request));
            }
            if call.assert.iter().any(|assertion| assertion.kinds() != 1) {
                problems
                    .push(format!("each assertion of `{}` needs exactly one kind", call.request));
            }
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn khop_mot_phan_object_va_mang() {
        let actual = json!({"key": "main", "items": [{"label": "A", "url": "/a"}, {"label": "B"}]});
        assert!(matches(&json!({"items": [{"label": "B"}]}), &actual));
        assert!(!matches(&json!({"items": [{"label": "C"}]}), &actual));
        assert!(!matches(&json!({"key": "footer"}), &actual));
    }

    #[test]
    fn thay_cho_giu_nguyen_gia_tri_hay_thanh_chu() {
        let vars = HashMap::from([("step0".to_owned(), json!({"body": {"id": "x1", "n": 3}}))]);
        assert_eq!(fill(&json!("{{step0/body/n}}"), &vars).unwrap(), json!(3));
        assert_eq!(
            fill_str("/menus/{{step0/body/id}}?n={{step0/body/n}}", &vars).unwrap(),
            "/menus/x1?n=3"
        );
        assert!(fill(&json!("{{step1/body}}"), &vars).is_err());
    }
}
