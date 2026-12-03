//! Index cho danh sách có phân trang (bước 70 P9 mục 3): mỗi danh sách duyệt bằng
//! keyset có index cột lọc + cột sắp + id, để database nhảy thẳng tới điểm bắt đầu trang. Không index cũ
//! nào là tiền tố của index mới, nên không xoá index nào. Số liệu theo ngày và lịch sử phiên bản sắp theo
//! `day` / `version` — duy nhất trong một chương trình, nên index unique sẵn có đã đủ.

use autoxide_kernel::migration::Plan;

pub(crate) struct Migration;

/// `(bảng, tên index, cột)` thêm mới.
const ADDED: [(&str, &str, &[&str]); 1] = [
    // `GET /promotions/{id}/participations`: theo thứ tự tạo.
    (
        "promotions_participations",
        "promotions_participations_page_idx",
        &["tenant_id", "promotion_id", "id"],
    ),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_list_indexes"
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
