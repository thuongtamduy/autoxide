//! Migrations of module `files`: `m0001_create_files` creates the tables; `m0002_tenant_list_index` adds the index of
//! the tenant-wide file list; `m0003_file_rename_and_filters` adds renaming and the filters of the file list;
//! `m0004_tenant_trash_index` adds the index of the tenant-wide trash list; `m0005_attachments` links files to
//! records of other modules; `m0006_public_files` marks files as public; `m0007_withheld_files` hides the files of a
//! record; `m0008_copied_files` marks the copies a split makes; `m0009_image_dimensions` keeps the width and height of
//! images; `m0010_kept_and_borrowed_files` marks the links whose file must stay or was only borrowed; `m0011_evidence`
//! keeps copies of files as evidence; `m0012_stored_files` dates files and names those a module stored itself;
//! `m0013_evidence_scan` ties waiting evidence to its virus scan.

// `files_file.copied_from` và `files_attachments.lent_elsewhere` (dấu của lượt tách khách, bản 0.9) không còn ai đọc hay ghi. Chưa bỏ cột:
// bản 0.9 đọc chúng ở mọi câu, mà lúc cập nhật cuốn chiếu nó còn chạy cạnh bản này. Bản phát hành sau bỏ.

mod m0001_create_files;
mod m0002_tenant_list_index;
mod m0003_file_rename_and_filters;
mod m0004_tenant_trash_index;
mod m0005_attachments;
mod m0006_public_files;
mod m0007_withheld_files;
mod m0008_copied_files;
mod m0009_image_dimensions;
mod m0010_kept_and_borrowed_files;
mod m0011_evidence;
mod m0012_stored_files;
mod m0013_evidence_scan;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_files::Migration),
        Box::new(m0002_tenant_list_index::Migration),
        Box::new(m0003_file_rename_and_filters::Migration),
        Box::new(m0004_tenant_trash_index::Migration),
        Box::new(m0005_attachments::Migration),
        Box::new(m0006_public_files::Migration),
        Box::new(m0007_withheld_files::Migration),
        Box::new(m0008_copied_files::Migration),
        Box::new(m0009_image_dimensions::Migration),
        Box::new(m0010_kept_and_borrowed_files::Migration),
        Box::new(m0011_evidence::Migration),
        Box::new(m0012_stored_files::Migration),
        Box::new(m0013_evidence_scan::Migration),
    ]
}
