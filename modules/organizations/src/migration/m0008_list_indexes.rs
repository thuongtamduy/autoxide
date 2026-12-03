//! Index cho danh sách có phân trang (bước 70 P9 mục 3): `GET /public/stores` duyệt
//! bằng keyset theo (`position`, `org_id`), nên index cột lọc + cột sắp + khoá phụ. Index cũ
//! `organizations_profile_public_idx` (`tenant_id`, `public`, `position`) là tiền tố của index mới: xoá
//! (`down` tạo lại).

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const TABLE: &str = "organizations_profile";
const ADDED: &str = "organizations_profile_public_page_idx";
const REPLACED: &str = "organizations_profile_public_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new(ADDED).on(TABLE, ["tenant_id", "public", "position", "org_id"]),
        );
        plan.drop_index(REPLACED, TABLE);
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(Index::new(REPLACED).on(TABLE, ["tenant_id", "public", "position"]));
        plan.drop_index(ADDED, TABLE);
    }
}
