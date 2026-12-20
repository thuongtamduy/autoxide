//! Mọi lý do `audit` chạm dữ liệu của khách khác khách nó được trao, khai một chỗ trong `Manifest::cross_tenant`
//! để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch ký checkpoint chạy một job cho cả database: tìm khách có chuỗi trên database đó rồi ký ở khách của từng chuỗi.
pub(crate) const ANCHOR_CHECKPOINTS: CrossTenant = CrossTenant::new(
    "audit.anchor_checkpoints",
    "The checkpoint schedule (one job per database) finds the tenants with an audit hash chain on that database, \
     then signs and publishes a checkpoint of each chain in the tenant it belongs to.",
);

/// Bước kiểm `audit.chain` của `autoxide doctor` và task `audit.verify_anchors`: đọc chuỗi của mọi khách trên mọi
/// database, đối chiếu với sổ khách và checkpoint ngoài database; bước kiểm `audit.unkeyed_hashes` đếm dòng còn giá trị
/// băm kiểu cũ. Chỉ đọc.
pub(crate) const VERIFY_CHAINS: CrossTenant = CrossTenant::new(
    "audit.verify_chains",
    "The `audit.chain` doctor check and the `audit.verify_anchors` task read the audit hash chain of every tenant \
     on every database and compare it with the tenant registry and the checkpoints kept outside the database; the \
     `audit.unkeyed_hashes` doctor check reads the entries of every tenant to count those that still hold hashes \
     written by an older version. They change nothing.",
);

/// Bản nâng cấp dữ liệu của chuỗi audit, chạy qua mọi khách trên database đang nâng cấp: `u0001_sign_chain_heads` ký
/// (lùi: bỏ ký) đầu chuỗi, `u0002_origin_out_of_chain` (lùi) băm lại chuỗi không kèm chữ ký nguồn,
/// `u0003_unkeyed_hashes` (và task `audit.clear_unkeyed_hashes` làm lại việc đó) bỏ dữ liệu của dòng còn giá trị băm
/// không khoá.
pub(crate) const SIGN_CHAIN_HEADS: CrossTenant = CrossTenant::new(
    "audit.sign_chain_heads",
    "The data upgrades of the audit hash chain go through every tenant on the database being upgraded (the task \
     named below, through every tenant on every database): \
     `u0001_sign_chain_heads` signs each chain head (going back: turns every chain back to the unkeyed format), \
     `u0002_origin_out_of_chain` (going back) hashes chains again without request origins, and \
     `u0003_unkeyed_hashes` (and the operator task `audit.clear_unkeyed_hashes`, which does it again) removes the \
     data of entries that still hold unkeyed hashes of personal values.",
);

/// Lịch dọn audit quá hạn chạy một job cho cả database: tìm khách có chuỗi trên database đó rồi dọn ở khách của từng
/// chuỗi, cả khách đã xoá hẳn (nhật ký giữ đủ thời hạn luật). Khi một khách bị xoá hẳn, module mở nó một lần để bỏ phần
/// dữ liệu của các dòng giữ lại (`erased.rs`).
pub(crate) const PURGE_EXPIRED: CrossTenant = CrossTenant::new(
    "audit.purge_expired",
    "The daily purge (one job per database) finds the tenants with an audit hash chain on that database, then \
     removes the entries older than the retention period in the tenant each chain belongs to, deleted tenants \
     included (their entries are kept for that period). When a tenant is deleted, the module opens it once to \
     erase the personal details of the entries it keeps.",
);

/// Task `audit.rotate_chain_key` (người vận hành chạy): xoay khoá chuỗi của từng khách và ký lại bằng khoá mới các
/// bằng chứng của khách đó (tài khoản đã xoá, bỏ dữ liệu riêng dòng).
pub(crate) const ROTATE_CHAIN_KEYS: CrossTenant = CrossTenant::new(
    "audit.rotate_chain_keys",
    "The operator task `audit.rotate_chain_key` rotates the audit chain key of every tenant and signs again, with \
     the new key, the proofs kept in that tenant (deleted accounts, entries whose data was removed).",
);

pub(crate) fn all() -> [CrossTenant; 5] {
    [ANCHOR_CHECKPOINTS, VERIFY_CHAINS, SIGN_CHAIN_HEADS, PURGE_EXPIRED, ROTATE_CHAIN_KEYS]
}
