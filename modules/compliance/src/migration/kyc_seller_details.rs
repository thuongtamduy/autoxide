//! `m0024_kyc_seller_details`: hồ sơ định danh ghi các mục NĐ 248/2026/NĐ-CP Điều 18 (LG-3c) — cần đối chiếu văn bản gốc.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

/// Năm cột trống được (hồ sơ cũ không có): `birth_date` (`YYYY-MM-DD`, cá nhân), `address` (trụ sở / địa chỉ),
/// `representative_name` (người đại diện của tổ chức, hộ kinh doanh), `document_country` (nước cấp giấy tờ, mã
/// ISO 3166-1 hai chữ), `document_expires_on` (`YYYY-MM-DD`, hạn của giấy tờ — hộ chiếu phải còn hạn đủ lâu).
/// Ngày lưu chữ `YYYY-MM-DD`: không có giờ, so sánh theo chữ đúng thứ tự trên cả SQLite và Postgres.
pub(super) struct KycSellerDetails;

const TABLE: &str = "compliance_kyc_profiles";
const COLUMNS: [(&str, u32); 5] = [
    ("birth_date", 10),
    ("address", 500),
    ("representative_name", 200),
    ("document_country", 2),
    ("document_expires_on", 10),
];

impl autoxide_kernel::migration::Migration for KycSellerDetails {
    fn name(&self) -> &'static str {
        "m0024_kyc_seller_details"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ nhận một `ADD COLUMN` mỗi câu `ALTER TABLE`: thêm từng cột.
        for (column, length) in COLUMNS {
            plan.alter_table(
                Alter::table(TABLE).add_column(schema::string_len_null(column, length)),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (column, _) in COLUMNS.iter().rev() {
            plan.alter_table(Alter::table(TABLE).drop_column(*column));
        }
    }
}
