//! Cờ "không kê khai, tính nộp" của thuế dòng đơn (nông sản thô doanh nghiệp bán cho doanh nghiệp từ 01/01/2026): thuế
//! 0, khác không chịu thuế. Cũng là dấu đơn đã được tính thuế cho người mua `enterprise`, để hoá đơn lập sau tính cùng
//! cách. Chỉ thêm cột có mặc định: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "orders_line_taxes";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0019_line_tax_not_declared"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE).add_column(schema::boolean("not_declared").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column("not_declared"));
    }
}
