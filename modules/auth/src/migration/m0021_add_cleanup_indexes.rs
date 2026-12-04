//! Index cho job dọn dẹp: `auth_refresh_token(expires_at)` và `(revoked_at)`. Job dọn
//! hằng giờ xoá theo hai cột này; thiếu index thì mỗi lần quét cả bảng (mỗi lần refresh thêm
//! một dòng, bảng lớn nhanh) và, trên SQLite, giữ kết nối ghi duy nhất suốt lúc quét.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const INDEXES: [(&str, &str, &[&str]); 2] = [
    ("auth_refresh_token_expires_idx", "auth_refresh_token", &["expires_at"]),
    ("auth_refresh_token_revoked_idx", "auth_refresh_token", &["revoked_at"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0021_add_cleanup_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (name, table, columns) in INDEXES {
            plan.create_index((Index::new(name)).on(table, columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (name, table, _) in INDEXES {
            plan.drop_index(name, table);
        }
    }
}
