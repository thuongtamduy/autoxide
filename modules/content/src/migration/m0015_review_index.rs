//! Index cho nguồn việc "chờ duyệt" của hộp việc (bước 51 P2): đếm mục có `review_requested_at`
//! của một khách không quét cả bảng.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const INDEX: &str = "content_entries_review_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_review_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new(INDEX).on("content_entries", ["tenant_id", "review_requested_at", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, "content_entries");
    }
}
