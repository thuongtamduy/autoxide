//! Địa chỉ nhận tin về kết quả yêu cầu của người không có tài khoản hay của cha mẹ / người giám hộ gửi thay: giữ
//! trên dòng yêu cầu đến khi yêu cầu đóng quá hạn giữ (`request_contact::CONTACT_KEEP_HOURS`), rồi xoá. Địa chỉ chưa
//! xác nhận có hạn xác nhận (`contact_confirm_by`); quá hạn thì xoá. Dòng có sẵn: chưa có.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_request_contact"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::string_len_null("contact_email", 254)),
        );
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::string_len_null("contact_locale", 8)),
        );
        // Có giá trị: địa chỉ chưa được người nhận xác nhận, chỉ nhận thư xác nhận tới lúc này.
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::timestamp_with_time_zone_null("contact_confirm_by")),
        );
        // Lúc chủ nhân xác nhận địa chỉ: xác nhận sau khi yêu cầu đóng thì địa chỉ giữ thêm một ngày từ lúc này.
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::timestamp_with_time_zone_null("contact_confirmed_at")),
        );
        // Nhân sự xác nhận thay chủ nhân (người giám hộ đến tận nơi…): ai, vì sao. Xoá cùng địa chỉ.
        plan.alter_table(
            Alter::table("privacy_request").add_column(schema::uuid_null("contact_confirmed_by")),
        );
        plan.alter_table(
            Alter::table("privacy_request").add_column(schema::text_null("contact_confirm_reason")),
        );
        // Lúc thư xác nhận được tính vào hạn mức thư của địa chỉ: event giao lại không đếm lần nữa.
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::timestamp_with_time_zone_null("contact_counted_at")),
        );
        // Job dọn địa chỉ chưa xác nhận quá hạn quét mọi khách theo hạn xác nhận.
        plan.create_index(
            Index::new("privacy_request_contact_confirm_sweep_idx")
                .on("privacy_request", ["contact_confirm_by", "id"]),
        );
        // Job dọn địa chỉ quét mọi khách theo lúc đóng (như `privacy_breach_closed_sweep_idx`).
        plan.create_index(
            Index::new("privacy_request_closed_sweep_idx")
                .on("privacy_request", ["closed_at", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("privacy_request_closed_sweep_idx", "privacy_request");
        plan.drop_index("privacy_request_contact_confirm_sweep_idx", "privacy_request");
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_counted_at"));
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_confirm_reason"));
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_confirmed_by"));
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_confirmed_at"));
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_confirm_by"));
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_locale"));
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_email"));
    }
}
