//! Mỗi cỡ ảnh thu nhỏ có hai bản: JPEG / PNG và WebP. Unique index của `media_variant`
//! thêm cột `content_type`, để hai bản cùng cỡ cùng nằm được trong bảng.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// Index cũ (m0004): một dòng cho mỗi (item, phiên bản, chiều rộng).
const OLD: &str = "media_variant_unique";
/// Index mới: một dòng cho mỗi (item, phiên bản, chiều rộng, loại nội dung).
const NEW: &str = "media_variant_format_unique";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_variant_formats"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index(OLD, "media_variant");
        plan.create_index(
            Index::unique(NEW)
                .on("media_variant", ["item_id", "version_id", "width", "content_type"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Index cũ không chứa nổi hai bản cùng cỡ: bỏ dòng của bản WebP trước. File của chúng ở
        // nơi lưu không còn dòng nào trỏ tới; `media.make_variants` của phiên bản sau hay việc
        // xoá item không dọn chúng — chấp nhận được cho một lần hạ phiên bản.
        plan.sql("DELETE FROM media_variant WHERE content_type = 'image/webp'");
        plan.drop_index(NEW, "media_variant");
        plan.create_index(
            Index::unique(OLD).on("media_variant", ["item_id", "version_id", "width"]),
        );
    }
}
