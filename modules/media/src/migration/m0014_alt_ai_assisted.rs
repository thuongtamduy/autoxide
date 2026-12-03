//! Cột `alt_ai_assisted` của `media_item` (bước 37, Luật Trí tuệ nhân tạo 134/2025/QH15 từ 01/3/2026 —
//! cần đối chiếu văn bản gốc / người có chuyên môn pháp lý): `alt` mặc định viết từ gợi ý của AI
//! (`POST /media/{id}/alt-suggestion`) để giao diện gắn nhãn. Tệp có sẵn: `false`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_alt_ai_assisted"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("media_item")
                .add_column(schema::boolean("alt_ai_assisted").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("media_item").drop_column("alt_ai_assisted"));
    }
}
