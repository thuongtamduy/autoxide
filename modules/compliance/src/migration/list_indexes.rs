//! Index cho danh sách có phân trang (bước 70 P9 mục 3): mỗi danh sách duyệt bằng
//! keyset có index cột lọc + cột sắp + id, để database nhảy thẳng tới điểm bắt đầu trang. Không index cũ
//! nào là tiền tố của index mới, nên không xoá index nào.

use autoxide_kernel::migration::Plan;

pub(super) struct ListIndexes;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 3] = [
    // `GET /documents`: theo loại rồi id.
    ("compliance_documents", "compliance_documents_page_idx", &["tenant_id", "kind", "id"]),
    // `GET /documents/{id}/acceptance-stats`: `GROUP BY version` của một văn bản, keyset theo phiên bản.
    (
        "compliance_acceptances",
        "compliance_acceptances_stats_idx",
        &["tenant_id", "document_id", "version"],
    ),
    // `GET /me/consents`: theo mục đích rồi id.
    (
        "compliance_consents",
        "compliance_consents_subject_page_idx",
        &["tenant_id", "subject_kind", "subject_key", "purpose", "id"],
    ),
];

impl autoxide_kernel::migration::Migration for ListIndexes {
    fn name(&self) -> &'static str {
        "m0022_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, name, columns) in ADDED {
            super::index(plan, table, name, columns, false);
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, name, _) in ADDED {
            plan.drop_index(name, table);
        }
    }
}
