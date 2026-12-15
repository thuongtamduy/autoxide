//! Chủ thể không có tài khoản và đồng ý thay trẻ em: bảng `privacy_subject` (khoá tra là mã băm có khoá, không lưu email /
//! số điện thoại thô; ngày sinh); sổ đồng ý ghi AI trả lời (`party`: chính chủ thể / cha mẹ, người giám hộ / link rút) và
//! người đồng ý thay; trạng thái hiện tại giữ riêng câu trả lời của cha mẹ / người giám hộ. Dòng có sẵn: chính chủ thể
//! trả lời, chưa có đồng ý thay.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_subjects"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("privacy_subject")
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("subject_id"))
                .column(schema::string_len("kind", 10))
                .column(schema::string_len("lookup_hash", 64))
                .column(schema::uuid_null("contact_id"))
                .column(schema::date_null("birth_date"))
                .column(schema::timestamp_with_time_zone_null("erased_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một chủ thể cho mỗi giá trị trong khách (mã băm đã gồm loại): đích tra cứu, và chặn hai dòng cho cùng một
        // email khi hai lệnh ghi chạy cùng lúc.
        plan.create_index(
            Index::unique("privacy_subject_lookup_unique")
                .on("privacy_subject", ["tenant_id", "lookup_hash"]),
        );
        // ID dùng trong sổ đồng ý (ID người dùng với loại `user`): duy nhất TRONG khách — khách khác nêu cùng một ID
        // người dùng không chiếm được dòng của khách này.
        plan.create_index(
            Index::unique("privacy_subject_id_unique")
                .on("privacy_subject", ["tenant_id", "subject_id"]),
        );
        plan.alter_table(
            Alter::table("privacy_consent")
                .add_column(schema::string_len("party", 10).default("subject")),
        );
        plan.alter_table(
            Alter::table("privacy_consent")
                .add_column(schema::string_len_null("guardian_relation", 20)),
        );
        plan.alter_table(
            Alter::table("privacy_consent")
                .add_column(schema::string_len_null("guardian_name", 200)),
        );
        plan.alter_table(
            Alter::table("privacy_consent_state")
                .add_column(schema::boolean("guardian_granted").default(false)),
        );
        plan.alter_table(
            Alter::table("privacy_consent_state")
                .add_column(schema::integer_null("guardian_notice_version")),
        );
        plan.alter_table(
            Alter::table("privacy_consent_state")
                .add_column(schema::timestamp_with_time_zone_null("guardian_updated_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_consent_state").drop_column("guardian_updated_at"));
        plan.alter_table(
            Alter::table("privacy_consent_state").drop_column("guardian_notice_version"),
        );
        plan.alter_table(Alter::table("privacy_consent_state").drop_column("guardian_granted"));
        plan.alter_table(Alter::table("privacy_consent").drop_column("guardian_name"));
        plan.alter_table(Alter::table("privacy_consent").drop_column("guardian_relation"));
        plan.alter_table(Alter::table("privacy_consent").drop_column("party"));
        plan.drop_table("privacy_subject");
    }
}
