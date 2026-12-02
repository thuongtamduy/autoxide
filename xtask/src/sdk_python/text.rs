//! Viết mã Python của bộ sinh SDK: kiểu hợp, `Literal`, `TypedDict`, docstring, chuỗi, tên.

use std::fmt::Write as _;

use serde_json::Value;

use super::Field;

/// `Literal[…]` của các giá trị JSON (chuỗi, số nguyên, bool).
pub(super) fn literal(values: &[&Value]) -> String {
    let parts: Vec<String> = values
        .iter()
        .map(|value| match value {
            Value::Bool(true) => "True".to_owned(),
            Value::Bool(false) => "False".to_owned(),
            Value::Null => "None".to_owned(),
            other => other.to_string(),
        })
        .collect();
    format!("Literal[{}]", parts.join(", "))
}

/// Hợp các kiểu, bỏ trùng, `None` đứng cuối.
pub(super) fn union(kinds: Vec<String>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut none = false;
    for kind in kinds {
        for part in split_top_level(&kind) {
            if part == "None" {
                none = true;
            } else if !parts.contains(&part) {
                parts.push(part);
            }
        }
    }
    if parts.iter().any(|part| part == "Any") {
        return "Any".to_owned();
    }
    if none {
        parts.push("None".to_owned());
    }
    if parts.is_empty() { "None".to_owned() } else { parts.join(" | ") }
}

/// Tách `A | B[C | D]` thành `A`, `B[C | D]`.
pub(super) fn split_top_level(kind: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    let mut in_string = false;
    let mut previous = ' ';
    for c in kind.chars() {
        if c == '"' && previous != '\\' {
            in_string = !in_string;
        }
        match c {
            '[' if !in_string => depth += 1,
            ']' if !in_string => depth -= 1,
            '|' if depth == 0 && !in_string => {
                parts.push(current.trim().to_owned());
                current.clear();
                previous = c;
                continue;
            }
            _ => {}
        }
        current.push(c);
        previous = c;
    }
    parts.push(current.trim().to_owned());
    parts.into_iter().filter(|part| !part.is_empty()).collect()
}

/// Định nghĩa `TypedDict`: dạng lớp khi mọi khoá là định danh Python, không thì dạng hàm.
pub(super) fn typed_dict(name: &str, description: Option<&Value>, fields: &[Field]) -> String {
    let mut out = String::new();
    let declared = |field: &Field| {
        if field.required {
            field.annotation.clone()
        } else {
            format!("NotRequired[{}]", field.annotation)
        }
    };
    if fields.iter().all(|field| is_identifier(&field.key)) {
        let _ = writeln!(out, "class {name}(TypedDict):");
        let text = description.and_then(Value::as_str).unwrap_or_default();
        docstring(&mut out, if text.is_empty() { name } else { text }, "    ");
        for field in fields {
            out.push('\n');
            comment(&mut out, field.description.as_deref(), "    ");
            let _ = writeln!(out, "    {}: {}", field.key, declared(field));
        }
    } else {
        docstring_comment(&mut out, description);
        let _ = writeln!(out, "{name} = TypedDict(");
        let _ = writeln!(out, "    {},", py_string(name));
        out.push_str("    {\n");
        for field in fields {
            comment(&mut out, field.description.as_deref(), "        ");
            let _ = writeln!(
                out,
                "        {}: {},",
                py_string(&field.key),
                py_string(&declared(field))
            );
        }
        out.push_str("    },\n)\n");
    }
    out
}

/// Docstring `"""…"""` thụt `pad`.
pub(super) fn docstring(out: &mut String, text: &str, pad: &str) {
    let text = text.trim().replace('\\', "\\\\").replace("\"\"\"", "\\\"\\\"\\\"");
    let text = if text.ends_with('"') { format!("{text} ") } else { text };
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 1 {
        let _ = writeln!(out, "{pad}\"\"\"{text}\"\"\"");
        return;
    }
    let _ = writeln!(out, "{pad}\"\"\"{}", lines[0].trim_end());
    for line in &lines[1..] {
        if line.trim().is_empty() {
            out.push('\n');
        } else {
            let _ = writeln!(out, "{pad}{}", line.trim_end());
        }
    }
    let _ = writeln!(out, "{pad}\"\"\"");
}

/// Mô tả thành chú thích `#:` (Sphinx đọc được) trên một trường.
pub(super) fn comment(out: &mut String, text: Option<&str>, pad: &str) {
    for line in text.unwrap_or_default().lines() {
        let _ = writeln!(out, "{pad}#: {}", line.trim_end());
    }
}

pub(super) fn docstring_comment(out: &mut String, description: Option<&Value>) {
    for line in description.and_then(Value::as_str).unwrap_or_default().lines() {
        let _ = writeln!(out, "# {}", line.trim_end());
    }
}

/// Chuỗi Python trong nháy đơn (nháy kép là của `Literal["…"]` bên trong).
pub(super) fn py_string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

pub(super) fn is_identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
}

/// Định danh Python từ một tên: ký tự lạ thành `_`, từ khoá thêm `_` (`from` → `from_`).
pub(super) fn identifier(name: &str) -> String {
    let mut out: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// `If-Match` → `if_match`.
pub(super) fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

/// `ship_to` → `ShipTo`.
pub(super) fn pascal(name: &str) -> String {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect()
}
