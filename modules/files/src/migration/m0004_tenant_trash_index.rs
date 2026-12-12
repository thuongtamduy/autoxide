//! The index of the tenant-wide trash list (`GET /api/v1/trash` with `files.manage`), which pages by ID without a
//! filter on the uploader: `files_file_trash_idx` starts with `owner_id`, so it cannot serve that list.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_tenant_trash_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("files_file_tenant_trash_idx")
                .on("files_file", ["tenant_id", "id"])
                .trashed_only(),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("files_file_tenant_trash_idx", "files_file");
    }
}
