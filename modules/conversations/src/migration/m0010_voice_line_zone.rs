//! Bỏ cột `utc_offset_minutes` của `conversations_voice_lines`: giờ nhận gọi lại tính theo múi giờ IANA của nút
//! (cài đặt `organizations.timezone`, kế thừa theo cây), như `bookings` và các module khác. Độ lệch cũ không chuyển
//! được sang cài đặt của `organizations` (bảng của module khác), nên nút cần đặt `organizations.timezone`.
//! `down` thêm lại cột với giá trị mặc định cũ (420, giờ Việt Nam).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "conversations_voice_lines";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_voice_line_zone"
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: giá trị cũ được thay bằng `organizations.timezone`; trước 1.0 không giữ bản chạy song song.
        plan.alter_table(Alter::table(TABLE).drop_column("utc_offset_minutes"));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE).add_column(schema::integer("utc_offset_minutes").default(420)),
        );
    }
}
