//! Đồng ý theo phiên bản thông báo: thông báo đổi nội dung trọng yếu thì đồng ý cho bản cũ thôi tính.
//!
//! - `privacy_purpose.consent_from_version`: phiên bản thông báo thấp nhất mà một lần đồng ý còn tính.
//! - `privacy_notice.reconsent`: phiên bản này đòi xin lại đồng ý (đặt `consent_from_version` bằng nó).
//!
//! Dữ liệu có sẵn: trước migration không biết bản nào chỉ sửa câu chữ, nên mọi phiên bản sau bản 1 tính là đổi trọng
//! yếu (như mặc định của lệnh đăng thông báo từ nay): đồng ý cho bản cũ hơn bản đang dùng thôi tính, phải xin lại.
//! Chặt hơn là an toàn: đồng ý không biết rõ nội dung mới thì không có hiệu lực (Luật 91/2025 Điều 9 khoản 2).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_notice_reconsent"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_purpose")
                .add_column(schema::integer("consent_from_version").default(1)),
        );
        plan.alter_table(
            Alter::table("privacy_notice").add_column(schema::boolean("reconsent").default(false)),
        );
        // Mọi khách cùng lúc: migration chạy trên cả database, không theo khách.
        plan.sql("UPDATE privacy_notice SET reconsent = TRUE WHERE version > 1");
        plan.sql("UPDATE privacy_purpose SET consent_from_version = version");
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_notice").drop_column("reconsent"));
        plan.alter_table(Alter::table("privacy_purpose").drop_column("consent_from_version"));
    }
}
