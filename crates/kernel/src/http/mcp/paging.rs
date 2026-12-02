//! Pagination of `tools/list`, `resources/list` and `prompts/list` (MCP "Pagination": an opaque `cursor` in,
//! `nextCursor` out while more items remain).
//!
//! The cursor names the last item of the page (its `name`, or `uri` for resources), so a page stays right
//! when the caller's permissions change between two calls; a cursor whose item is gone is refused with
//! -32602 and the client starts again without one.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value};

use super::protocol::RpcError;

// Trang lớn: nhiều client MCP (kể cả bản phổ biến) chỉ đọc trang đầu, bỏ qua `nextCursor` — trang 500 chứa đủ mọi
// tool của bản cài đầy đủ hôm nay, nên client đó không mất tool; chỉ bản cài rất lớn mới sang trang hai.
/// Most items in one page of a list method.
pub(super) const PAGE_SIZE: usize = 500;

/// Prefix of a cursor's content, so a cursor of a future format is refused instead of misread.
const VERSION: &str = "v1:";

/// One page of `items` (already filtered and in their fixed order) after `cursor`, and the cursor of the next
/// page. `key` is the field that identifies an item (`name` or `uri`).
pub(super) fn page(
    items: Vec<Value>,
    key: &str,
    params: &Map<String, Value>,
    size: usize,
) -> Result<(Vec<Value>, Option<String>), RpcError> {
    let start = match params.get("cursor") {
        None | Some(Value::Null) => 0,
        Some(Value::String(cursor)) => {
            let after = decode(cursor).ok_or_else(invalid)?;
            let position = items
                .iter()
                .position(|item| item.get(key).and_then(Value::as_str) == Some(after.as_str()))
                .ok_or_else(invalid)?;
            position + 1
        }
        Some(_) => return Err(invalid()),
    };
    let rest: Vec<Value> = items.into_iter().skip(start).collect();
    let more = rest.len() > size;
    let page: Vec<Value> = rest.into_iter().take(size).collect();
    let next = if more {
        page.last().and_then(|item| item.get(key)).and_then(Value::as_str).map(encode)
    } else {
        None
    };
    Ok((page, next))
}

fn invalid() -> RpcError {
    RpcError::invalid_params(
        "Invalid cursor: list again without `cursor` to start from the first page.",
    )
}

fn encode(after: &str) -> String {
    URL_SAFE_NO_PAD.encode(format!("{VERSION}{after}"))
}

fn decode(cursor: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    String::from_utf8(bytes).ok()?.strip_prefix(VERSION).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn items(count: usize) -> Vec<Value> {
        (0..count).map(|index| json!({"name": format!("m.t{index:02}")})).collect()
    }

    fn params(cursor: Option<&str>) -> Map<String, Value> {
        let mut params = Map::new();
        if let Some(cursor) = cursor {
            params.insert("cursor".to_owned(), Value::from(cursor));
        }
        params
    }

    fn names(page: &[Value]) -> Vec<&str> {
        page.iter().map(|item| item["name"].as_str().unwrap()).collect()
    }

    #[test]
    fn di_het_cac_trang_theo_cursor() {
        let (first, next) = page(items(5), "name", &params(None), 2).unwrap();
        assert_eq!(names(&first), ["m.t00", "m.t01"]);
        let (second, next) = page(items(5), "name", &params(next.as_deref()), 2).unwrap();
        assert_eq!(names(&second), ["m.t02", "m.t03"]);
        let (last, next) = page(items(5), "name", &params(next.as_deref()), 2).unwrap();
        assert_eq!(names(&last), ["m.t04"]);
        assert_eq!(next, None);
    }

    #[test]
    fn vua_mot_trang_thi_khong_co_cursor() {
        let (all, next) = page(items(2), "name", &params(None), 2).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(next, None);
    }

    #[test]
    fn cursor_hong_hay_muc_da_mat_thi_loi_32602() {
        for bad in ["%%%", "eDp5", &encode("m.gone")] {
            let error = page(items(3), "name", &params(Some(bad)), 2).unwrap_err();
            assert_eq!(error.code, -32602, "{bad}");
        }
        let mut wrong_type = Map::new();
        wrong_type.insert("cursor".to_owned(), json!(3));
        assert!(page(items(3), "name", &wrong_type, 2).is_err());
    }
}
