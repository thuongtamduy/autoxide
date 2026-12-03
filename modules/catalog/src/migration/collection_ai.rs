//! m0014: cột `ai_assisted` của `catalog_collections` (bước 55): chữ của bộ sưu tập (tiêu đề, mô tả,
//! SEO) soạn từ gợi ý của AI, để giao diện gắn nhãn khi công khai (Luật Trí tuệ nhân tạo
//! 134/2025/QH15 từ 01/3/2026 — cần đối chiếu văn bản gốc; như `content`). Dòng có sẵn: `false`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(super) struct AddCollectionAiAssisted;

impl autoxide_kernel::migration::Migration for AddCollectionAiAssisted {
    fn name(&self) -> &'static str {
        "m0014_collection_ai_assisted"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("catalog_collections")
                .add_column(schema::boolean("ai_assisted").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("catalog_collections").drop_column("ai_assisted"));
    }
}
