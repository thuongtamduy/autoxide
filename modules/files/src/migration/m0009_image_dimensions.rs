//! Width and height of image files: `width` and `height` on `files_file`, in pixels, written by the job that makes the
//! thumbnails (`variants.rs`). `NULL`: not an image, or not known. Read with the file's row: no index is needed.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_image_dimensions"
    }

    // Hai cột cho phép NULL, không giá trị mặc định: kích thước của ảnh đã có là chưa biết (không giải mã lại ảnh cũ khi
    // nâng cấp); cả hai database thêm cột tại chỗ.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").add_column(schema::big_integer_null("width")));
        plan.alter_table(Alter::table("files_file").add_column(schema::big_integer_null("height")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").drop_column("height"));
        plan.alter_table(Alter::table("files_file").drop_column("width"));
    }
}
