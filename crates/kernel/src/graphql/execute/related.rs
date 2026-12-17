// Nạp quan hệ GraphQL theo lô: gom id của mọi cha cùng tầng thành một lời gọi REST của field đích.

use super::*;

// Một lô nạp quan hệ đang gom id.
pub(super) struct Batch {
    keys: std::sync::Mutex<Vec<String>>,
    result: tokio::sync::OnceCell<Result<Arc<Vec<Json>>, async_graphql::Error>>,
}

// Bản ghi liên quan của `parent` theo `relation`: gom id của mọi cha cùng tầng thành lô ≤ 100 id, mỗi lô một lời
// gọi REST `target`.
pub(in crate::graphql) async fn related(
    caller: &Caller,
    target: &Operation,
    relation: &Relation,
    parent: &Json,
) -> Result<Vec<Json>, async_graphql::Error> {
    // Id có dấu phẩy không gửi được trong danh sách cách nhau bằng dấu phẩy: coi như không có bản ghi liên quan.
    let Some(key) = parent
        .get(relation.key)
        .filter(|key| !key.is_null())
        .map(scalar_text)
        .filter(|key| !key.is_empty() && !key.contains(','))
    else {
        return Ok(Vec::new());
    };
    let slot = format!("{}.{}", relation.on, relation.field);
    let batch = {
        let mut batches =
            caller.batches.lock().map_err(|_| internal("relation loader poisoned"))?;
        let open = batches
            .get(&slot)
            .filter(|batch| batch.keys.lock().is_ok_and(|keys| keys.len() < BATCH))
            .cloned();
        let batch = match open {
            Some(batch) => batch,
            None => {
                let batch = Arc::new(Batch {
                    keys: std::sync::Mutex::new(Vec::new()),
                    result: tokio::sync::OnceCell::new(),
                });
                batches.insert(slot.clone(), batch.clone());
                batch
            }
        };
        if let Ok(mut keys) = batch.keys.lock()
            && !keys.contains(&key)
        {
            keys.push(key.clone());
        }
        batch
    };
    // Nhường một lượt: các field anh em (phần tử khác của cùng danh sách) kịp ghi id vào lô trước khi lô chạy.
    tokio::task::yield_now().await;
    let found = batch
        .result
        .get_or_init(|| async {
            // Đóng lô (bỏ khỏi bảng dưới cùng khoá với lúc ghi id): id tới sau vào lô mới.
            let keys = {
                let mut batches =
                    caller.batches.lock().map_err(|_| internal("relation loader poisoned"))?;
                if batches.get(&slot).is_some_and(|open| Arc::ptr_eq(open, &batch)) {
                    batches.remove(&slot);
                }
                batch
                    .keys
                    .lock()
                    .map(|keys| keys.clone())
                    .map_err(|_| internal("relation loader poisoned"))?
            };
            load(caller, target, relation, &keys).await.map(Arc::new)
        })
        .await
        .clone()?;
    Ok(found
        .iter()
        .filter(|item| item.get(relation.matches).map(scalar_text).as_deref() == Some(key.as_str()))
        .cloned()
        .collect())
}

// Một lời gọi `target` cho các id `keys` (theo `next_cursor` khi là trang).
async fn load(
    caller: &Caller,
    target: &Operation,
    relation: &Relation,
    keys: &[String],
) -> Result<Vec<Json>, async_graphql::Error> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    let name_of = |wire: &str| {
        target
            .args
            .iter()
            .find(|arg| arg.place == Place::Query && arg.wire == wire)
            .map(|arg| arg.name.clone())
    };
    let parameter = name_of(relation.parameter).unwrap_or_default();
    // `first` / `after` của trang (tên có thể đã đổi nếu operation có tham số trùng tên).
    let (first, after) = (name_of("limit"), name_of("cursor"));
    for _ in 0..MAX_RELATION_PAGES {
        let mut args = async_graphql::indexmap::IndexMap::new();
        args.insert(Name::new(&parameter), Value::from(keys.join(",")));
        if let Some(first) = &first {
            args.insert(Name::new(first), Value::from(200));
        }
        if let (Some(after), Some(cursor)) = (&after, &cursor) {
            args.insert(Name::new(after), Value::from(cursor.clone()));
        }
        let (body, _) = call(caller, target, &args).await?;
        let Json::Object(mut map) = body else {
            return Err(internal("the REST answer of a relation is not an object"));
        };
        match map.remove("data") {
            Some(Json::Array(page)) => items.extend(page),
            _ => return Err(internal("the REST answer of a relation has no list")),
        }
        cursor = map
            .get("pagination")
            .and_then(|pagination| pagination.get("next_cursor"))
            .and_then(Json::as_str)
            .map(str::to_owned);
        if cursor.is_none() || !relation.many {
            return Ok(items);
        }
    }
    Err(graphql_error(
        Error::new(
            ErrorKind::PayloadTooLarge,
            "graphql_relation_too_large",
            "Too many related records to load as `{field}`; list them with `{operation}` instead.",
        )
        .with_param("field", relation.field)
        .with_param("operation", relation.operation),
    ))
}

// Giá trị field quan hệ.
pub(in crate::graphql) fn related_value(
    found: Vec<Json>,
    item: &Shape,
    many: bool,
) -> Option<FieldValue<'static>> {
    if many {
        Some(FieldValue::list(
            found.into_iter().map(|value| shape::owned(value, item).unwrap_or(FieldValue::NULL)),
        ))
    } else {
        found.into_iter().next().and_then(|value| shape::owned(value, item))
    }
}

// Id dạng chữ để so (chuỗi giữ nguyên, số thành chữ).
fn scalar_text(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}
