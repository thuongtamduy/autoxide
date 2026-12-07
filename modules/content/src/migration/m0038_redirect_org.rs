//! Chuyển hướng riêng theo website: hai cửa hàng cùng đổi `/about` thì mỗi bên giữ chuyển hướng của
//! mình, website này không theo chuyển hướng của website kia. Cột `org_id` (nút sở hữu) vào khoá
//! unique của đường dẫn cũ, như đường dẫn công khai (`m0013_site_paths`). Dòng cũ: nút của mục đích
//! nếu có, không thì nút gốc (= ID của khách). Cột NULL được ở database, service luôn ghi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

const TABLE: &str = "content_redirects";
const UNIQUE: &str = "content_redirects_path_unique";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0038_redirect_org"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("org_id")));
        // tenant-scope: migration điền cột mới cho mọi dòng của mọi khách; mục đích cùng khách.
        plan.sql(
            "UPDATE content_redirects SET org_id = COALESCE((SELECT e.org_id FROM content_entries e \
             WHERE e.id = content_redirects.to_entry_id AND e.tenant_id = content_redirects.tenant_id), \
             tenant_id)",
        );
        plan.drop_index(UNIQUE, TABLE);
        plan.create_index(
            Index::unique(UNIQUE).on(TABLE, ["tenant_id", "org_id", "locale", "from_path"]),
        );
    }

    // Lùi lại khi hai website đã có chuyển hướng cùng đường dẫn thì vấp unique: xoá một bên trước.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index(UNIQUE, TABLE);
        plan.create_index(Index::unique(UNIQUE).on(TABLE, ["tenant_id", "locale", "from_path"]));
        plan.alter_table(Alter::table(TABLE).drop_column("org_id"));
    }
}
