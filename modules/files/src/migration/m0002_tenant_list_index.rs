//! The index of the tenant-wide file list (`GET /api/v1/files` with `files.manage`), which pages by ID without a
//! filter on the uploader.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_tenant_list_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("files_file_tenant_idx").on("files_file", ["tenant_id", "id"]).live_only(),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("files_file_tenant_idx", "files_file");
    }
}
