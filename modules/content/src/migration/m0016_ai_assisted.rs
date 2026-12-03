//! Cột `ai_assisted` của `content_entries` và `content_published` (bước 37, Luật Trí tuệ nhân tạo
//! 134/2025/QH15 từ 01/3/2026 — cần đối chiếu văn bản gốc / người có chuyên môn pháp lý): nội
//! dung một người viết hay sửa từ gợi ý của AI, để giao diện gắn nhãn khi công khai. Khác
//! `ai_generated` (AI viết cả bài). Dòng có sẵn: `false`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLES: [&str; 2] = ["content_entries", "content_published"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_ai_assisted"
    }

    fn up(&self, plan: &mut Plan) {
        // Mỗi lệnh `ALTER TABLE` một cột: SQLite không nhận nhiều thay đổi trong một lệnh.
        for table in TABLES {
            plan.alter_table(
                Alter::table(table).add_column(schema::boolean("ai_assisted").default(false)),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES.iter().rev() {
            plan.alter_table(Alter::table(*table).drop_column("ai_assisted"));
        }
    }
}
