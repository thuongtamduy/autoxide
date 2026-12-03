//! Bỏ cột `utc_offset_minutes` của `conversations_voice_lines`: giờ nhận gọi lại tính theo múi giờ IANA của nút
//! (cài đặt `organizations.timezone`, kế thừa theo cây), như `bookings` và các module khác. Độ lệch cũ không chuyển
//! được sang cài đặt của `organizations` (bảng của module khác), nên nút cần đặt `organizations.timezone`.
//! `down` thêm lại cột với giá trị mặc định cũ (420, giờ Việt Nam).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "conversations_voice_lines";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0010_voice_line_zone"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // migration-safety: giá trị cũ được thay bằng `organizations.timezone`; trước 1.0 không giữ bản chạy song song.
        manager
            .alter_table(Table::alter().table(TABLE).drop_column("utc_offset_minutes").to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(TABLE)
                    .add_column(schema::integer("utc_offset_minutes").default(420))
                    .to_owned(),
            )
            .await
    }
}
