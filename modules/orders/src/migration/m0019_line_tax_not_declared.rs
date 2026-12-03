//! Cờ "không kê khai, tính nộp" của thuế dòng đơn (nông sản thô doanh nghiệp bán cho doanh nghiệp từ 01/01/2026): thuế
//! 0, khác không chịu thuế. Cũng là dấu đơn đã được tính thuế cho người mua `enterprise`, để hoá đơn lập sau tính cùng
//! cách. Chỉ thêm cột có mặc định: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "orders_line_taxes";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0019_line_tax_not_declared"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(TABLE)
                    .add_column(schema::boolean("not_declared").default(false))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(Table::alter().table(TABLE).drop_column("not_declared").to_owned())
            .await
    }
}
