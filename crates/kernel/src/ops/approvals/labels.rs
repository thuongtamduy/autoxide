//! Readable names of the record IDs an approval request's details hold, for the person reading it.

// Vì sao đọc lúc xem (không lưu vào `details`): tên người, tên nút là dữ liệu có thể đổi và có thể là dữ liệu cá nhân;
// không lưu thì không phải xoá theo chính sách lưu giữ, và người đọc chỉ thấy tên bản ghi họ được thấy LÚC ĐỌC.

use std::collections::HashMap;

use super::*;

/// At most this many IDs are named per request (the details hold at most 50 fields).
const MAX_IDS: usize = 200;

/// Fills `labels` of every field of `details` whose name a module registered (`StartContext::record_labels`): the
/// names of the records `principal` may see in `tenant`. A module that fails is skipped (logged): the request is
/// still shown, with bare IDs.
pub(super) async fn name_records(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    details: &mut ApprovalDetails,
) {
    let Some(resources) = &state.resources else { return };
    // Gom ID theo module trả lời (theo con trỏ của `Arc`): một lần hỏi cho mỗi module, không phải mỗi trường.
    let mut asked: Vec<(Arc<dyn crate::resource::labels::RecordLabels>, Vec<Uuid>)> = Vec::new();
    let mut total = 0;
    for field in &mut details.fields {
        let name = field.name.strip_prefix('?').unwrap_or(&field.name);
        let Some(source) = resources.labels_of(name) else { continue };
        let ids = ids_in(&field.value);
        if ids.is_empty() || total + ids.len() > MAX_IDS {
            continue;
        }
        total += ids.len();
        match asked.iter_mut().find(|(known, _)| Arc::ptr_eq(known, &source)) {
            Some((_, wanted)) => wanted.extend(ids),
            None => asked.push((source, ids)),
        }
    }
    let mut names: HashMap<Uuid, String> = HashMap::new();
    for (source, mut ids) in asked {
        ids.sort();
        ids.dedup();
        match source.labels(tenant, principal, &ids).await {
            // Chỉ nhận tên của ID đã hỏi module này: module trả thừa không ghi đè tên của module khác.
            Ok(found) => names.extend(found.into_iter().filter(|(id, _)| ids.contains(id))),
            Err(error) => tracing::warn!(
                code = error.code(),
                "naming the records of an approval request failed"
            ),
        }
    }
    if names.is_empty() {
        return;
    }
    for field in &mut details.fields {
        let name = field.name.strip_prefix('?').unwrap_or(&field.name);
        if resources.labels_of(name).is_none() {
            continue;
        }
        for id in ids_in(&field.value) {
            if let Some(label) = names.get(&id) {
                // Tên do người dùng đặt: ký tự ẩn / đổi chiều viết thành `\\uXXXX` như giá trị của lệnh.
                field.labels.insert(id.to_string(), super::details::visible(label));
            }
        }
    }
}

/// The UUIDs in a field's value: a text, or a list of texts (anything else holds none).
fn ids_in(value: &str) -> Vec<Uuid> {
    match serde_json::from_str::<serde_json::Value>(value) {
        Ok(serde_json::Value::String(text)) => text.parse().ok().into_iter().collect(),
        Ok(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().and_then(|text| text.parse().ok()))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_trong_chuoi_hay_danh_sach() {
        let id = Uuid::now_v7();
        assert_eq!(ids_in(&format!("\"{id}\"")), [id]);
        assert_eq!(ids_in(&format!("[\"{id}\", 3, \"x\"]")), [id]);
        assert!(ids_in("\"•••\"").is_empty() && ids_in("true").is_empty());
    }
}
