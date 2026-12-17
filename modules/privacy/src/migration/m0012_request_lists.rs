//! Danh sách yêu cầu cho nhân sự: sắp theo hạn thực hiện (`due_at`), lọc theo người xử lý, theo chủ thể + trạng thái,
//! và yêu cầu còn mở sắp / đã quá hạn — mỗi cách lọc + sắp một index khớp (lọc, rồi cột sắp, rồi `id`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const INDEXES: [(&str, &[&str]); 5] = [
    ("privacy_request_due_idx", &["tenant_id", "due_at", "id"]),
    ("privacy_request_status_due_idx", &["tenant_id", "status", "due_at", "id"]),
    // Còn mở (`closed_at` trống) có hạn trước một mốc: quá hạn / sắp quá hạn, sắp theo hạn.
    ("privacy_request_open_due_idx", &["tenant_id", "closed_at", "due_at", "id"]),
    ("privacy_request_assignee_idx", &["tenant_id", "assignee_id", "id"]),
    ("privacy_request_user_status_idx", &["tenant_id", "user_id", "status", "id"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_request_lists"
    }

    fn up(&self, plan: &mut Plan) {
        for (name, columns) in INDEXES {
            plan.create_index(Index::new(name).on("privacy_request", columns.iter().copied()));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (name, _) in INDEXES {
            plan.drop_index(name, "privacy_request");
        }
    }
}
